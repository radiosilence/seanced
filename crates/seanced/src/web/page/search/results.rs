//! What a search has found: the folders peers hold, best first.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use askama::Template;
use koan_kit_web as kit;
use slsk_engine::slsk_proto::RawStr;
use slsk_engine::slsk_proto::peer::SearchResponse;
use uuid::Uuid;

use super::actions::{Again, Download};
use super::{FOUND, KEEP, Search, stale};
use crate::db::{self, SearchTab};
use crate::folders::{Filter, Folder};
use crate::search;
use crate::web::UiState;
use crate::web::page::browse;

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

/// The folders a tab found, the first `shown` of them.
#[derive(Template)]
#[template(path = "search/results.html")]
pub(super) struct Results {
    tab: Uuid,
    query: String,
    stale: bool,
    /// What it found, with the folders beyond those shown left out.
    found: Found,
    /// How many were.
    more: usize,
    shown: usize,
    /// Whether the peers behind the folders are online, as far as the
    /// server has said.
    statuses: HashMap<String, &'static str>,
}

impl Results {
    pub(super) async fn of(s: &UiState, tab: &SearchTab, shown: usize) -> anyhow::Result<Self> {
        let mut found = Found::by(s, tab).await?;
        let shown = shown.clamp(1, KEEP);
        let more = found.folders.len().saturating_sub(shown);
        found.folders.truncate(shown);
        let mut results = Self {
            tab: tab.id,
            query: tab.query.clone(),
            stale: stale(tab),
            found,
            more,
            shown,
            statuses: HashMap::new(),
        };
        results.statuses = results
            .users()
            .into_iter()
            .filter_map(|u| Some((u.to_string(), s.peers.status.answer(u)?.ok()?)))
            .collect();
        Ok(results)
    }

    /// The peers behind the folders shown.
    pub(super) fn users(&self) -> HashSet<&str> {
        let folders = self.found.folders.iter();
        folders.map(|f| f.username.as_str()).collect()
    }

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

    fn status(&self, f: &Folder) -> Option<&'static str> {
        self.statuses.get(&f.username).copied()
    }

    fn crumbs(&self, f: &Folder) -> Vec<browse::Child> {
        browse::crumbs(f.remote_path.as_bytes())
    }
    fn id(&self, f: &Folder) -> u64 {
        folder_id(f)
    }
    /// A folder of the path to `f`, in its peer's shares.
    fn folder(&self, f: &Folder, at: &browse::Child) -> String {
        let at = browse::Key(at.path.clone());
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
