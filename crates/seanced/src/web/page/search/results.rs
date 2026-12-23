//! What a search has found: the folders peers hold, best first.

use std::sync::Arc;

use askamastar::{Changes, Live, Part, view};
use axum::http::StatusCode;
use axum::response::Result;
use koan_kit_web as kit;
use slsk_engine::slsk_proto::RawStr;
use slsk_engine::slsk_proto::peer::SearchResponse;
use uuid::Uuid;

use super::actions::{Again, Download};
use super::{FOUND, KEEP, Search, run, stale};
use crate::db::{self, SearchTab};
use crate::folders::{Filter, Folder};
use crate::live::{self, Topic};
use crate::search;
use crate::web::page::browse;
use crate::web::{UiState, unread};

/// The answers as albums, best first.
pub(super) fn best(responses: &[Arc<SearchResponse>], query: &str, lossless: bool) -> Vec<Folder> {
    let filter = Filter {
        lossless,
        ..Default::default()
    };
    crate::folders::relevant(
        crate::folders::group(responses.iter().map(Arc::as_ref), &filter),
        query,
    )
}

/// What a tab's search has found: as it was kept, or as far as peers have
/// answered. Folders are best first, and none from a banned peer.
pub(super) struct Found {
    pub(super) folders: Vec<Folder>,
    responses: usize,
    /// Folders found, of which the best [`KEEP`] are kept.
    found: usize,
    error: Option<String>,
    finished: Option<chrono::DateTime<chrono::Utc>>,
    searching: bool,
}

impl Found {
    pub(super) async fn by(s: &UiState, tab: &SearchTab) -> anyhow::Result<Self> {
        let engine = s.app.session.engine();
        if tab.searched_at.is_some() {
            let mut folders = db::search_tab_folders(&s.app.db, tab.id).await?;
            folders.retain(|f| engine.is_none_or(|e| !e.is_banned(&f.username)));
            return Ok(Self {
                folders,
                responses: tab.responses as usize,
                found: tab.found as usize,
                error: tab.error.clone(),
                finished: tab.searched_at,
                searching: false,
            });
        }
        let heard = search::heard(&tab.query).unwrap_or_default();
        let responses =
            engine.map_or_else(Default::default, |e| search::unbanned(e, &heard.responses));
        let mut folders = best(&responses, &tab.query, tab.lossless);
        let found = folders.len();
        folders.truncate(KEEP);
        Ok(Self {
            folders,
            responses: responses.len(),
            found,
            error: heard.error.as_ref().map(|e| e.to_string()),
            finished: heard.finished,
            searching: !heard.done,
        })
    }
}

/// Which search's folders, and how many of them.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Shown {
    tab: Uuid,
    query: String,
    folders: usize,
}

impl Shown {
    pub(super) fn of(tab: &SearchTab, folders: usize) -> Self {
        Self {
            tab: tab.id,
            query: tab.query.clone(),
            folders: folders.clamp(1, KEEP),
        }
    }
}

/// The folders a tab found. They come in by the second while it searches, and
/// the tabs and the form around them stay as they are.
#[view("search/results.html")]
pub(super) struct Results {
    at: Shown,
    stale: bool,
    /// What it found, with the folders beyond those shown left out.
    found: Found,
    /// How many were.
    more: usize,
    /// Whether the peer behind each folder is online.
    online: Vec<Live<Online>>,
}

impl Part for Results {
    type Key = Shown;
    type Cx = UiState;

    fn key(&self) -> Shown {
        self.at.clone()
    }

    async fn load(at: Shown, s: &UiState) -> Result<Self> {
        let tab = db::search_tab(&s.app.db, at.tab).await.map_err(unread)?;
        let tab = tab.ok_or(StatusCode::NOT_FOUND)?;
        // A search lost to a restart starts again here; one running is joined.
        if tab.searched_at.is_none() {
            run(s, tab.id, tab.query.clone(), tab.lossless);
        }
        let mut found = Found::by(s, &tab).await.map_err(unread)?;
        let more = found.folders.len().saturating_sub(at.folders);
        found.folders.truncate(at.folders);
        let mut online = Vec::new();
        for f in &found.folders {
            // Kept results can be hours old: who is online is asked anew.
            if let Some(engine) = s.app.session.engine().filter(|_| !found.searching) {
                s.peers.ask_status(engine, &f.username);
            }
            online.push(Online::live((folder_id(f), f.username.clone()), s).await?);
        }
        Ok(Self {
            at,
            stale: stale(&tab),
            found,
            more,
            online,
        })
    }

    fn changes(at: Shown, _: &UiState) -> Changes {
        live::follow([
            Topic::Search(at.tab),
            Topic::Heard(at.query.trim().to_lowercase()),
            Topic::Bans,
        ])
    }
}

/// Whether the peer behind a folder is online, as far as the server has said.
#[view("search/online.html")]
struct Online {
    folder: u64,
    username: String,
    status: Option<&'static str>,
}

impl Part for Online {
    type Key = (u64, String);
    type Cx = UiState;

    fn key(&self) -> Self::Key {
        (self.folder, self.username.clone())
    }

    async fn load((folder, username): Self::Key, s: &UiState) -> Result<Self> {
        Ok(Self {
            folder,
            status: s.peers.status.answer(&username).and_then(Result::ok),
            username,
        })
    }

    fn changes((_, username): Self::Key, _: &UiState) -> Changes {
        live::follow([Topic::Peer(username)])
    }
}

impl Results {
    /// A folder's card: what it is called, and whether its peer can send it
    /// now. A lossless one is marked along its edge.
    fn card(&self, f: &Folder) -> kit::Card<'static> {
        let path = f.remote_path.to_string_lossy();
        let card =
            kit::Card::new(crate::web::folder_heading(&path).unwrap_or_else(|| f.username.clone()))
                .id(format!("r-{}", folder_id(f)))
                .status(if f.free_slot {
                    kit::Status::ok("free slot")
                } else {
                    kit::Status::wait(format!("queue {}", f.queue_length))
                });
        if f.lossless {
            card.class("border-l-2 border-l-brand")
        } else {
            card
        }
    }

    fn crumbs(&self, f: &Folder) -> Vec<browse::tree::Child> {
        browse::tree::crumbs(f.remote_path.as_bytes())
    }
    fn id(&self, f: &Folder) -> u64 {
        folder_id(f)
    }
    /// A folder of the path to `f`, in its peer's shares.
    fn folder(&self, f: &Folder, at: &browse::tree::Child) -> String {
        let at = browse::place::Key(at.path.clone());
        browse::Browse::at()
            .username(&f.username)
            .key(at)
            .to_string()
    }
    /// A file's path below the result's folder, which keeps a disc
    /// subfolder's name when discs are grouped into one result.
    fn within(&self, f: &Folder, file: &crate::folders::File) -> String {
        let full = file.remote.as_bytes();
        let rest = full
            .strip_prefix(f.remote_path.as_bytes())
            .and_then(|r| r.strip_prefix(b"\\"))
            .unwrap_or(full);
        RawStr(rest.to_vec().into())
            .to_string_lossy()
            .replace('\\', "/")
    }
    fn size(&self, b: &u64) -> String {
        kit::size(*b)
    }
    fn quality(&self, f: &Folder) -> String {
        match (f.lossless, f.bit_depth, f.sample_rate, f.bitrate) {
            (true, Some(d), Some(r), _) => format!("{d}/{}", r as f64 / 1000.0),
            (true, ..) => "lossless".into(),
            (false, _, _, Some(b)) => format!("{b} kbps"),
            _ => "lossy".into(),
        }
    }
}

/// What names a folder in the page and to its download: stable while a search
/// regroups what it has heard, so an open list of files stays with its folder.
pub(super) fn folder_id(f: &Folder) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    (&f.username, f.remote_path.as_bytes()).hash(&mut h);
    h.finish()
}
