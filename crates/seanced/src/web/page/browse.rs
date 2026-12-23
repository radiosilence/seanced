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

use koan_kit_web as kit;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use askama::Template;
use askama_datastar::Html;
use askamastar::{Action, Address as _, Changes, Page, get, post, view};
use axum::extract::State;
use axum::response::{Response, Result};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use slsk_engine::slsk_proto::RawStr;
use slsk_engine::slsk_proto::peer::Directory;

use super::Tab;
use crate::live::{self, Topic};
use crate::web::layout::Frame;
use crate::web::{Draw, UiState, accepted, failed};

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

/// A folder or file by its path on the peer, `\`-separated bytes that are
/// not always UTF-8, as addresses and forms name it: the base64 of them. The
/// top is empty, and written `-` where an address needs something.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(in crate::web) struct Key(pub(in crate::web) Vec<u8>);

const TOP: &str = "-";

impl From<Key> for String {
    fn from(Key(path): Key) -> Self {
        if path.is_empty() {
            return TOP.into();
        }
        URL_SAFE_NO_PAD.encode(path)
    }
}

impl TryFrom<String> for Key {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if text == TOP {
            return Ok(Self::default());
        }
        let path = URL_SAFE_NO_PAD.decode(text);
        path.map(Self).map_err(|_| "not a folder's key")
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&String::from(self.clone()))
    }
}

pub(in crate::web) struct Child {
    pub(in crate::web) path: Vec<u8>,
    pub(in crate::web) name: String,
    /// Files in it and every folder under it.
    pub(in crate::web) files: usize,
}

/// The folders directly under `at` (the top level when empty), and `at`
/// itself when the peer listed it. Peers list only the folders holding
/// files, so intermediate folders are inferred from the paths below them.
pub(in crate::web) fn level<'a>(
    dirs: &'a [Directory],
    at: &[u8],
) -> (Vec<Child>, Option<&'a Directory>) {
    let mut prefix = at.to_vec();
    if !prefix.is_empty() {
        prefix.push(b'\\');
    }
    let mut children: std::collections::BTreeMap<Vec<u8>, usize> = Default::default();
    let mut here = None;
    for d in dirs {
        let name = d.name.as_bytes();
        if name == at {
            here = Some(d);
            continue;
        }
        let Some(rest) = name.strip_prefix(prefix.as_slice()) else {
            continue;
        };
        let first = rest.split(|b| *b == b'\\').next().unwrap_or_default();
        if first.is_empty() {
            continue;
        }
        let mut path = prefix.clone();
        path.extend_from_slice(first);
        *children.entry(path).or_default() += d.files.len();
    }
    let children = children
        .into_iter()
        .map(|(path, files)| Child {
            name: RawStr(path[prefix.len()..].to_vec().into()).to_string_lossy(),
            files,
            path,
        })
        .collect();
    (children, here)
}

/// Each folder from the top down to `at`, for going back up.
pub(in crate::web) fn crumbs(at: &[u8]) -> Vec<Child> {
    let mut out = Vec::new();
    if at.is_empty() {
        return out;
    }
    let mut path = Vec::new();
    for part in at.split(|b| *b == b'\\') {
        if !path.is_empty() {
            path.push(b'\\');
        }
        path.extend_from_slice(part);
        out.push(Child {
            path: path.clone(),
            name: RawStr(part.to_vec().into()).to_string_lossy(),
            files: 0,
        });
    }
    out
}

pub(in crate::web) struct FileRow {
    key: Key,
    name: String,
    size: u64,
    quality: String,
}

#[derive(Clone)]
pub(in crate::web) struct Info {
    pub(in crate::web) description: String,
    pub(in crate::web) uploads: u32,
    pub(in crate::web) queue: u32,
    pub(in crate::web) free: bool,
}

/// Where a user's tree is: the open folder and the folders expanded under
/// it. All of it is in the address, so a reload, a link, or back and
/// forward draw the same tree. Expanded folders are named relative to the
/// open one (`open=A&open=A/B`), which keeps the address readable and lets
/// it survive a move up or down.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::web) struct Place {
    pub(in crate::web) username: String,
    pub(in crate::web) at: Vec<u8>,
    pub(in crate::web) open: BTreeSet<Vec<u8>>,
    /// Words that narrow the open folder to what is named by all of them.
    pub(in crate::web) filter: String,
}

/// `path` lies below `dir`, at any depth.
fn under(path: &[u8], dir: &[u8]) -> bool {
    if dir.is_empty() {
        return !path.is_empty();
    }
    path.len() > dir.len() && path.starts_with(dir) && path[dir.len()] == b'\\'
}

/// `path` is `dir` or lies below it.
fn within(path: &[u8], dir: &[u8]) -> bool {
    path == dir || under(path, dir)
}

impl Place {
    pub(in crate::web) fn of(q: &Browse) -> Self {
        let at = q.key.0.clone();
        Self {
            username: q.username.trim().to_string(),
            open: q.open.iter().map(|r| join(&at, r)).collect(),
            at,
            filter: q.filter.trim().to_string(),
        }
    }

    fn rel(&self, path: &[u8]) -> String {
        if path == self.at.as_slice() {
            return ".".into();
        }
        let start = if self.at.is_empty() {
            0
        } else {
            self.at.len() + 1
        };
        let rel = &path[start..];
        match std::str::from_utf8(rel) {
            Ok(r) if !r.contains('/') && !r.starts_with(RAW) => r.replace('\\', "/"),
            _ => format!("{RAW}{}", URL_SAFE_NO_PAD.encode(rel)),
        }
    }

    pub(in crate::web) fn address(&self) -> Browse {
        Browse::at()
            .username(&self.username)
            .key(Key(self.at.clone()))
            .open(self.open.iter().map(|p| self.rel(p)).collect::<Vec<_>>())
            .filter(&self.filter)
    }

    /// The same tree with `path` expanded, or collapsed along with every
    /// folder under it.
    pub(in crate::web) fn toggle(&self, path: &[u8]) -> Browse {
        let mut p = self.clone();
        if !p.open.remove(path) {
            p.open.insert(path.to_vec());
        } else {
            p.open.retain(|o| !under(o, path));
        }
        p.address()
    }

    /// `target` as the open folder, unfiltered. What was expanded below it
    /// stays expanded, and going up leaves the way back down expanded, as
    /// Finder does.
    pub(in crate::web) fn go(&self, target: &[u8]) -> Browse {
        let mut open: BTreeSet<Vec<u8>> = self.open.clone();
        if under(&self.at, target) {
            open.insert(self.at.clone());
            open.extend(
                self.at
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| **b == b'\\')
                    .map(|(i, _)| self.at[..i].to_vec()),
            );
        }
        open.retain(|o| under(o, target));
        Self {
            username: self.username.clone(),
            at: target.to_vec(),
            open,
            filter: String::new(),
        }
        .address()
    }
}

/// Marks a relative path the address cannot spell as itself: one that is
/// not UTF-8 or holds a `/`, given instead as the base64 of its bytes.
pub(in crate::web) const RAW: &str = "~";

/// A path named relative to `at`, back in the peer's own form.
fn join(at: &[u8], rel: &str) -> Vec<u8> {
    if rel == "." || rel.is_empty() {
        return at.to_vec();
    }
    let rel = match rel.strip_prefix(RAW) {
        Some(b) => URL_SAFE_NO_PAD.decode(b).unwrap_or_default(),
        None => rel.replace('/', "\\").into_bytes(),
    };
    let mut out = at.to_vec();
    if !out.is_empty() {
        out.push(b'\\');
    }
    out.extend_from_slice(&rel);
    out
}

pub(in crate::web) struct FolderRow {
    name: String,
    key: Key,
    /// Files in it and every folder under it.
    files: usize,
    go: Browse,
    toggle: Browse,
    /// Its own rows, drawn when it is expanded.
    inner: Option<Html>,
}

pub(in crate::web) enum Node {
    Folder(FolderRow),
    File(FileRow),
}

/// The rows of one folder in the tree: its folders, then its files, all of
/// them, since the peer sent the whole listing at once. Folders expanded in
/// the address are drawn with their own rows beneath them.
#[derive(Template)]
#[template(path = "browse/nodes.html")]
struct Nodes {
    username: String,
    nodes: Vec<Node>,
    /// They are the open folder's own, whose files can be ticked.
    top: bool,
    /// This client's own shares, which there is nothing to download from.
    mine: bool,
}

impl Nodes {
    fn size(&self, b: &u64) -> String {
        kit::size(*b)
    }
}

pub(in crate::web) fn tree(p: &Place, dirs: &[Directory], at: &[u8], mine: bool) -> Html {
    let (children, here) = level(dirs, at);
    let files = here.into_iter().flat_map(|d| {
        d.files.iter().map(|f| {
            let mut full = at.to_vec();
            full.push(b'\\');
            full.extend_from_slice(f.name.as_bytes());
            Node::File(FileRow {
                key: Key(full),
                name: f.name.to_string_lossy(),
                size: f.size,
                quality: quality(f),
            })
        })
    });
    let mut nodes: Vec<Node> = children
        .into_iter()
        .map(|c| {
            Node::Folder(FolderRow {
                go: p.go(&c.path),
                toggle: p.toggle(&c.path),
                inner: p
                    .open
                    .contains(&c.path)
                    .then(|| tree(p, dirs, &c.path, mine)),
                name: c.name,
                key: Key(c.path),
                files: c.files,
            })
        })
        .collect();
    nodes.extend(files);
    Nodes {
        username: p.username.clone(),
        nodes,
        top: at == p.at.as_slice(),
        mine,
    }
    .draw()
}

/// Most rows a filter draws; past it, more words narrow it.
const FOUND: usize = 500;

pub(in crate::web) struct FolderHit {
    /// Its path from the open folder.
    pub(in crate::web) name: String,
    key: Key,
    /// Files in it and every folder under it.
    files: usize,
    go: Browse,
}

pub(in crate::web) struct FileHit {
    pub(in crate::web) name: String,
    /// The folder it is in, from the open folder; empty for the open one.
    folder: String,
    key: Key,
    size: u64,
    quality: String,
}

pub(in crate::web) enum Hit {
    Folder(FolderHit),
    File(FileHit),
}

/// What under the open folder holds every word of the filter, ignoring
/// case: each folder whose path does, the shallowest only, then each file
/// whose path and name do and whose folder did not. The first [`FOUND`] of
/// them, and how many there are.
pub(in crate::web) fn found(p: &Place, dirs: &[Directory]) -> (Vec<Hit>, usize) {
    let words: Vec<String> = p.filter.split_whitespace().map(str::to_lowercase).collect();
    let start = if p.at.is_empty() { 0 } else { p.at.len() + 1 };
    let rel = |path: &[u8]| RawStr(path[start.min(path.len())..].to_vec().into()).to_string_lossy();
    let holds = |text: &str| {
        let text = text.to_lowercase();
        words.iter().all(|w| text.contains(w.as_str()))
    };
    // Every folder under the open one, listed or only implied by a path
    // below it. Sorted, so a folder comes before those inside it.
    let mut folders: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
    for d in dirs {
        let name = d.name.as_bytes();
        if !under(name, &p.at) {
            continue;
        }
        for (i, b) in name.iter().enumerate().skip(start) {
            if *b == b'\\' {
                *folders.entry(name[..i].to_vec()).or_default() += d.files.len();
            }
        }
        *folders.entry(name.to_vec()).or_default() += d.files.len();
    }
    let mut matched: BTreeSet<Vec<u8>> = BTreeSet::new();
    let covered = |path: &[u8], matched: &BTreeSet<Vec<u8>>| {
        matched.contains(path)
            || path
                .iter()
                .enumerate()
                .any(|(i, b)| *b == b'\\' && matched.contains(&path[..i]))
    };
    let mut hits = Vec::new();
    let mut total = 0;
    for (path, files) in &folders {
        if covered(path, &matched) || !holds(&rel(path)) {
            continue;
        }
        matched.insert(path.clone());
        total += 1;
        if hits.len() < FOUND {
            hits.push(Hit::Folder(FolderHit {
                name: rel(path).replace('\\', " / "),
                key: Key(path.clone()),
                files: *files,
                go: p.go(path),
            }));
        }
    }
    for d in dirs {
        let name = d.name.as_bytes();
        if !within(name, &p.at) || covered(name, &matched) {
            continue;
        }
        let folder = rel(name);
        for f in &d.files {
            let file = f.name.to_string_lossy();
            if !holds(&format!("{folder}\\{file}")) {
                continue;
            }
            total += 1;
            if hits.len() < FOUND {
                let mut full = name.to_vec();
                full.push(b'\\');
                full.extend_from_slice(f.name.as_bytes());
                hits.push(Hit::File(FileHit {
                    name: file,
                    folder: folder.replace('\\', " / "),
                    key: Key(full),
                    size: f.size,
                    quality: quality(f),
                }));
            }
        }
    }
    (hits, total)
}

#[derive(Template)]
#[template(path = "browse/found.html")]
struct Found {
    username: String,
    hits: Vec<Hit>,
    total: usize,
    mine: bool,
}

impl Found {
    fn size(&self, b: &u64) -> String {
        kit::size(*b)
    }
}

struct Crumb {
    name: String,
    to: Browse,
}

fn quality(f: &slsk_engine::slsk_proto::peer::FileEntry) -> String {
    use slsk_engine::slsk_proto::peer::FileEntry as F;
    let ext = f.extension.to_lowercase();
    match (
        f.attr(F::BIT_DEPTH),
        f.attr(F::SAMPLE_RATE),
        f.attr(F::BITRATE),
    ) {
        (Some(d), Some(r), _) => format!("{ext} {d}/{}", r as f64 / 1000.0),
        (_, _, Some(b)) => format!("{ext} {b} kbps"),
        _ => ext,
    }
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
            rows: Some(if p.filter.is_empty() {
                tree(p, dirs, &p.at, mine)
            } else {
                let (hits, total) = found(p, dirs);
                Found {
                    username: p.username.clone(),
                    hits,
                    total,
                    mine,
                }
                .draw()
            }),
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
            info: None,
            note: Some(note),
            asking,
        }
    }
}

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
            frame: if p.username.is_empty() {
                frame
            } else {
                frame.heading(p.username.clone())
            },
            username: p.username,
            me: engine.map(|e| e.username()),
            shares,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([
            Topic::Account,
            Topic::Peer(Place::of(self).username),
            Topic::Bans,
        ]))
    }
}

/// Asks a peer for their shares again rather than using the listing kept.
#[post("/browse/{username}/refresh")]
pub(in crate::web) struct Refresh {
    username: String,
}

pub(in crate::web) async fn refresh(
    State(s): State<UiState>,
    Refresh { username }: Refresh,
) -> Response {
    match s.app.session.engine() {
        Some(engine) if engine.username() == username => {
            s.own.listing(engine, true);
            live::changed([Topic::Peer(username)]);
        }
        _ => s.peers.shares.forget(&username),
    }
    accepted()
}

/// Files of one folder on a peer, downloaded as an album of their own.
#[post("/browse/{username}/files")]
pub(in crate::web) struct DownloadFiles {
    username: String,
    f: Vec<Key>,
    /// What was agreed to, when it is more than goes without asking.
    confirmed: Option<String>,
}

pub(in crate::web) async fn download_files(
    State(s): State<UiState>,
    DownloadFiles {
        username,
        f,
        confirmed,
    }: DownloadFiles,
) -> Response {
    download_album(&s, &username, f, confirmed).await
}

/// One file on a peer, from its own row.
#[post("/browse/{username}/file/{key}")]
pub(in crate::web) struct DownloadFile {
    username: String,
    key: Key,
}

pub(in crate::web) async fn download_file(
    State(s): State<UiState>,
    DownloadFile { username, key }: DownloadFile,
) -> Response {
    download_album(&s, &username, vec![key], None).await
}

/// `wanted`, all in one folder. Sizes come from the listing the page was drawn
/// from, not from the form.
async fn download_album(
    s: &UiState,
    username: &str,
    wanted: Vec<Key>,
    confirmed: Option<String>,
) -> Response {
    let Some(at) = wanted.first().map(|f| parent(&f.0).to_vec()) else {
        return failed(&anyhow::anyhow!("Tick the files to download."));
    };
    let Some(Ok((listing, _))) = s.peers.shares.answer(username) else {
        return failed(&anyhow::anyhow!(
            "That listing has expired; browse the folder again."
        ));
    };
    let Some(dir) = listing.iter().find(|d| d.name.as_bytes() == at.as_slice()) else {
        return failed(&anyhow::anyhow!("That folder is no longer in the listing."));
    };
    let files: Vec<(RawStr, u64)> = dir
        .files
        .iter()
        .filter_map(|f| {
            let mut full = at.clone();
            full.push(b'\\');
            full.extend_from_slice(f.name.as_bytes());
            let full = Key(full);
            wanted
                .contains(&full)
                .then(|| (RawStr(full.0.into()), f.size))
        })
        .collect();
    if files.is_empty() {
        return failed(&anyhow::anyhow!(
            "Those files are no longer in the listing."
        ));
    }
    let fields = wanted.iter().map(|f| (DownloadFiles::F, f.to_string()));
    let action = DownloadFiles::at(username);
    let sizes = files.iter().map(|f| f.1);
    if let Some(asked) = confirm_download(&action, fields.collect(), confirmed, sizes) {
        return asked;
    }
    let title = dir
        .name
        .to_string_lossy()
        .rsplit('\\')
        .next()
        .unwrap_or_default()
        .to_string();
    match s.app.jobs.from_files(username, files, title).await {
        Ok(job) => askama_datastar::events([kit::Flash::ok(format!("Downloading {}", job.title))
            .patch()
            .into()]),
        Err(e) => failed(&e),
    }
}

#[derive(Template)]
#[template(path = "downloads/confirm.html")]
struct DownloadConfirm<'a> {
    action: &'a Action,
    fields: Vec<(&'static str, String)>,
    count: usize,
    size: String,
    confirmation: String,
}

/// Ask about the files the handler will queue, including artwork and nested
/// albums, before doing `action` with `fields`. What is agreed to is the
/// total: a listing asked for again can change it between the two requests.
pub(super) fn confirm_download(
    action: &Action,
    fields: Vec<(&'static str, String)>,
    confirmed: Option<String>,
    sizes: impl Iterator<Item = u64>,
) -> Option<Response> {
    let (count, bytes) = sizes.fold((0usize, 0u128), |(n, sum), size| {
        (n + 1, sum + u128::from(size))
    });
    if count <= 50 {
        return None;
    }
    let confirmation = format!("{count}-{bytes}");
    if confirmed.as_ref() == Some(&confirmation) {
        return None;
    }
    let size = if bytes < 10_000_000 {
        "<0.01".to_owned()
    } else {
        format!("{:.2}", bytes as f64 / 1e9)
    };
    let sheet = DownloadConfirm {
        action,
        fields,
        count,
        size,
        confirmation,
    }
    .draw();
    Some(askama_datastar::events([crate::web::insert(
        "#download-confirm",
        askama_datastar::ElementPatchMode::Replace,
        &sheet,
    )]))
}

/// The folder a file or folder is in; the top for one at the top.
fn parent(path: &[u8]) -> &[u8] {
    path.iter()
        .rposition(|b| *b == b'\\')
        .map_or(&[][..], |i| &path[..i])
}

/// Every folder at or under `at` that holds music, grouped into albums: a
/// disc folder ("CD1") belongs to its parent, and its name becomes the
/// file's subdirectory so same-named tracks on different discs stay apart.
/// A folder with no music (scans, artwork, extras) goes with the nearest
/// album above it, as a subdirectory, and is left out when there is none:
/// alone it is no album, and searching for its name finds someone else's.
pub(in crate::web) fn albums(
    dirs: &[Directory],
    at: &[u8],
) -> BTreeMap<Vec<u8>, Vec<(RawStr, u64, String)>> {
    let mut out: BTreeMap<Vec<u8>, Vec<(RawStr, u64, String)>> = BTreeMap::new();
    let mut extras = Vec::new();
    for d in dirs {
        let name = d.name.as_bytes();
        if d.files.is_empty() || !within(name, at) {
            continue;
        }
        let music = d
            .files
            .iter()
            .any(|f| crate::folders::is_audio_name(&f.name.to_string_lossy()));
        if !music {
            extras.push(d);
            continue;
        }
        let (root, sub) = match name.iter().rposition(|b| *b == b'\\') {
            Some(i)
                if i >= at.len()
                    && crate::folders::is_disc(&String::from_utf8_lossy(&name[i + 1..])) =>
            {
                (
                    name[..i].to_vec(),
                    String::from_utf8_lossy(&name[i + 1..]).into_owned(),
                )
            }
            _ => (name.to_vec(), String::new()),
        };
        let files = out.entry(root).or_default();
        for f in &d.files {
            let mut full = name.to_vec();
            full.push(b'\\');
            full.extend_from_slice(f.name.as_bytes());
            files.push((RawStr(full.into()), f.size, sub.clone()));
        }
    }
    for d in extras {
        let name = d.name.as_bytes();
        let Some(root) = out
            .keys()
            .filter(|r| under(name, r))
            .max_by_key(|r| r.len())
            .cloned()
        else {
            continue;
        };
        let sub = String::from_utf8_lossy(&name[root.len() + 1..]).replace('\\', "/");
        let files = out.get_mut(&root).expect("a key just found");
        for f in &d.files {
            let mut full = name.to_vec();
            full.push(b'\\');
            full.extend_from_slice(f.name.as_bytes());
            files.push((RawStr(full.into()), f.size, sub.clone()));
        }
    }
    out
}

/// More than this is a whole collection, not a folder of albums.
const MAX_ALBUMS: usize = 200;

/// A folder on a peer and everything under it, one job per album.
#[post("/browse/{username}/tree/{key}")]
pub(in crate::web) struct DownloadTree {
    username: String,
    key: Key,
    /// What was agreed to, when it is more than goes without asking.
    confirmed: Option<String>,
}

/// Files and sizes come from the listing the page was drawn from.
pub(in crate::web) async fn download_tree(
    State(s): State<UiState>,
    DownloadTree {
        username,
        key,
        confirmed,
    }: DownloadTree,
) -> Response {
    let Some(Ok((listing, _))) = s.peers.shares.answer(&username) else {
        return failed(&anyhow::anyhow!(
            "That listing has expired; browse the folder again."
        ));
    };
    let albums = albums(&listing, &key.0);
    if albums.is_empty() {
        return failed(&anyhow::anyhow!("There is no music under that folder."));
    }
    if albums.len() > MAX_ALBUMS {
        return failed(&anyhow::anyhow!(
            "That is {} albums; open a folder with at most {MAX_ALBUMS}.",
            albums.len()
        ));
    }
    let action = DownloadTree::at(&username, &key);
    let sizes = albums.values().flatten().map(|f| f.1);
    if let Some(asked) = confirm_download(&action, Vec::new(), confirmed, sizes) {
        return asked;
    }
    let count = albums.len();
    let mut started = Vec::new();
    for (root, files) in albums {
        let folder = RawStr(root.into()).to_string_lossy();
        let title = folder.rsplit('\\').next().unwrap_or_default().to_string();
        match s
            .app
            .jobs
            .from_listing(&username, Some(folder), files, title)
            .await
        {
            Ok(job) => started.push(job.title),
            Err(e) => {
                return failed(&e.context(format!("started {} of {count} albums", started.len())));
            }
        }
    }
    let msg = match started.as_slice() {
        [one_title] => format!("Downloading {one_title}"),
        _ => format!("Downloading {count} albums"),
    };
    askama_datastar::events([
        kit::Flash::ok(&msg).patch().into(),
        kit::Confirm::close().into(),
    ])
}

#[cfg(test)]
mod confirmation_tests {
    use super::*;

    #[test]
    fn large_downloads_require_confirmation_of_the_current_total() {
        let ask = |count, confirmed: Option<&str>| {
            let sizes = std::iter::repeat_n(20_000_000, count);
            let action = DownloadFiles::at("peer");
            confirm_download(&action, Vec::new(), confirmed.map(str::to_string), sizes).is_some()
        };
        assert!(!ask(50, None));
        assert!(ask(51, None));
        assert!(!ask(51, Some("51-1020000000")));
        assert!(ask(52, Some("51-1020000000")));
    }

    #[test]
    fn confirmation_keeps_repeated_fields_and_escapes_the_peer() {
        let sheet = DownloadConfirm {
            action: &DownloadFiles::at("<peer>"),
            fields: vec![("f", "<one>".into()), ("f", "two".into())],
            count: 51,
            size: "1.02".into(),
            confirmation: "51-1020000000".into(),
        }
        .render()
        .unwrap();
        assert!(sheet.contains("1.02 GB"));
        assert!(sheet.contains(&askama_datastar::escaping::escaped("<one>")));
        assert!(!sheet.contains("<peer>"));
        assert_eq!(sheet.matches("name=\"f\"").count(), 2);
    }
}
