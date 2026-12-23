//! Browsing a user's shares, or this client's own, as a tree: the folder in
//! the address is the open one, and the folders under it expand in place,
//! the expanded ones named in the address too. Any folder or file in the
//! tree can be downloaded from its own row.
//!
//! A peer sends its whole share list at once, which for a large collection
//! is tens of thousands of folders and takes a while, so the last few lists
//! fetched are kept for a short time and each step through them is local.
//! Folders are named in URLs and forms by the base64 of their raw bytes:
//! peer paths are not always UTF-8, and a key is safe anywhere.

use std::sync::Arc;
use std::time::{Duration, Instant};

use askama::Template;
use askama_datastar::Html;
use askamastar::{Address as _, Back, Changes, Page, get, post, view};
use axum::extract::State;
use axum::response::Result;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use koan_kit_web as kit;
use slsk_engine::slsk_proto::peer::Directory;

use super::Tab;
use crate::live::{self, Topic};
use crate::web::layout::Frame;
use crate::web::{Draw, UiState};

pub(in crate::web) mod downloads;
pub(in crate::web) mod place;
pub(in crate::web) mod tree;

use place::{Key, Place, TOP, within};
use tree::{Found, crumbs, found, tree};

pub(in crate::web) type Listing = Arc<Vec<Directory>>;

/// This client's own listing, read from its share index. It is browsed
/// but never downloaded from, so it neither takes a peer's slot nor answers
/// a download.
#[derive(Clone, Default)]
pub(in crate::web) struct Own(Arc<parking_lot::Mutex<Option<(Instant, Listing)>>>);

/// Imports change the library often, so its own listing is read again
/// sooner than a peer's; between reads each step through it is a lookup,
/// not a copy of the share index.
const OWN_FRESH: Duration = Duration::from_secs(60);

impl Own {
    fn listing(&self, engine: &slsk_engine::Engine, fresh: bool) -> Listing {
        let mut c = self.0.lock();
        match &*c {
            Some((at, l)) if !fresh && at.elapsed() < OWN_FRESH => l.clone(),
            _ => {
                let l: Listing = Arc::new(engine.own_shares());
                *c = Some((Instant::now(), l.clone()));
                l
            }
        }
    }
}

impl From<Key> for String {
    fn from(Key(path): Key) -> Self {
        if path.is_empty() {
            return TOP.into();
        }
        URL_SAFE_NO_PAD.encode(path)
    }
}

#[derive(Clone)]
pub(in crate::web) struct Info {
    pub(in crate::web) description: String,
    pub(in crate::web) uploads: u32,
    pub(in crate::web) queue: u32,
    pub(in crate::web) free: bool,
}

struct Crumb {
    name: String,
    to: Browse,
}

/// A user's shares at the place the address names: the tree, or why it is not here yet.
#[derive(Template)]
#[template(path = "browse/shares.html")]
pub(in crate::web) struct Shares {
    username: String,
    mine: bool,
    banned: bool,
    folders: usize,
    /// The top, then each folder down to the open one.
    crumbs: Vec<Crumb>,
    /// The folder above the open one, when it is not the top.
    up: Option<Browse>,
    /// The tree shown.
    at: Browse,
    /// Files in this folder and every folder under it.
    tree_files: usize,
    /// The open folder holds files of its own.
    has_files: bool,
    /// The open folder's rows, drawn by [`Nodes`], or what the filter
    /// found, drawn by [`Found`].
    rows: Option<Html>,
    /// The same with more rows, where there are more.
    more: Option<Browse>,
    info: Option<Info>,
    /// Why there is no tree: the peer's answer is on its way, or did not come.
    note: Option<String>,
    /// The note says the peer's answer is on its way.
    asking: bool,
}

impl Shares {
    pub(in crate::web) fn tree(
        p: &Place,
        dirs: &[Directory],
        info: Option<Info>,
        mine: bool,
        banned: bool,
    ) -> Self {
        let mut crumbs = vec![Crumb {
            name: "top".into(),
            to: p.go(b""),
        }];
        crumbs.extend(self::crumbs(&p.at).into_iter().map(|c| Crumb {
            to: p.go(&c.path),
            name: c.name,
        }));
        let (rows, more) = if p.filter.is_empty() {
            tree(p, dirs, mine)
        } else {
            let (hits, total) = found(p, dirs);
            let more = total > hits.len();
            let found = Found {
                username: p.username.clone(),
                hits,
                total,
                mine,
            };
            (found.draw(), more)
        };
        let up = (crumbs.len() > 1).then(|| crumbs[crumbs.len() - 2].to.clone());
        Self {
            username: p.username.clone(),
            mine,
            banned,
            folders: dirs.len(),
            crumbs,
            up,
            at: p.address(),
            tree_files: dirs
                .iter()
                .filter(|d| within(d.name.as_bytes(), &p.at))
                .map(|d| d.files.len())
                .sum(),
            has_files: dirs
                .iter()
                .any(|d| d.name.as_bytes() == p.at.as_slice() && !d.files.is_empty()),
            rows: Some(rows),
            more: more.then(|| p.more()),
            info,
            note: None,
            asking: false,
        }
    }

    /// The shares at `p` as they stand: this account's own, a peer's answer
    /// or refusal, or a note that the peer is being asked.
    pub(in crate::web) fn of(s: &UiState, engine: &slsk_engine::Engine, p: &Place) -> Self {
        if engine.username() == p.username {
            return Self::tree(p, &s.own.listing(engine, false), None, true, false);
        }
        match s.peers.shares.answer(&p.username) {
            Some(Ok((listing, info))) => {
                Self::tree(p, &listing, info, false, engine.is_banned(&p.username))
            }
            Some(Err(e)) => Self::note(
                &p.username,
                format!("{} did not send their shares: {e}", p.username),
                false,
            ),
            None => Self::note(
                &p.username,
                format!("Asking {} for their shares…", p.username),
                true,
            ),
        }
    }

    fn note(username: &str, note: String, asking: bool) -> Self {
        Self {
            username: username.to_string(),
            mine: false,
            banned: false,
            folders: 0,
            crumbs: Vec::new(),
            up: None,
            at: Browse::at(),
            tree_files: 0,
            has_files: false,
            rows: None,
            more: None,
            info: None,
            note: Some(note),
            asking,
        }
    }
}

/// Rows drawn at first, and added as the last of them comes near. A peer can
/// have thousands of folders in one, and a phone that is given them all at
/// once hears no tap for seconds.
pub(in crate::web) const ROWS: usize = 200;

/// A tree as its address names it: see [`Place`].
#[get("/browse")]
#[derive(Debug, PartialEq)]
pub(in crate::web) struct Browse {
    username: String,
    /// The open folder.
    key: Key,
    /// The folders expanded under it, relative to it.
    pub(in crate::web) open: Vec<String>,
    filter: String,
    #[default(ROWS)]
    pub(in crate::web) shown: usize,
}

#[view("browse/page.html")]
pub(in crate::web) struct BrowseView {
    frame: Frame,
    username: String,
    /// The account signed in, whose own shares can be browsed too.
    me: Option<String>,
    shares: Option<Html>,
}

impl Page for Browse {
    type Cx = State<UiState>;
    type View = BrowseView;

    async fn load(&self, s: &State<UiState>) -> Result<BrowseView> {
        let p = Place::of(self);
        let engine = s.app.session.engine();
        let shares = engine.filter(|_| !p.username.is_empty()).map(|engine| {
            if engine.username() != p.username {
                s.peers.ask_shares(engine, &p.username);
            }
            Shares::of(s, engine, &p).draw()
        });
        let frame = Frame::of(&s.app, Tab::Browse).await?;
        Ok(BrowseView {
            frame: frame.heading((!p.username.is_empty()).then(|| p.username.clone())),
            username: p.username,
            me: engine.map(|e| e.username()),
            shares,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Changes {
        live::follow([
            Topic::Account,
            Topic::Peer(Place::of(self).username),
            Topic::Bans,
        ])
    }
}

/// Asks a peer for their shares again rather than using the listing kept.
#[post("/browse/{username}/refresh")]
pub(in crate::web) struct Refresh {
    username: String,
}

pub(in crate::web) async fn refresh(
    State(s): State<UiState>,
    back: Back,
    Refresh { username }: Refresh,
) -> Back {
    match s.app.session.engine() {
        Some(engine) if engine.username() == username => {
            s.own.listing(engine, true);
            live::changed([Topic::Peer(username)]);
        }
        _ => s.peers.shares.forget(&username),
    }
    back
}
