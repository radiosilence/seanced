//! A peer's folders as the page lists them: a level at a time, or those a filter finds.

use std::collections::{BTreeMap, BTreeSet};

use askama::Template;
use askama_datastar::Html;
use koan_kit_web as kit;
use slsk_engine::slsk_proto::RawStr;
use slsk_engine::slsk_proto::peer::Directory;

use super::Browse;
use super::downloads::{DownloadFile, DownloadFiles, DownloadTree};
use super::place::{Key, Place, under, within};
use crate::web::Draw;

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
    Folder(Box<FolderRow>),
    File(FileRow),
}

/// The rows of one folder in the tree: its folders, then its files. Folders
/// expanded in the address are drawn with their own rows beneath them. Each
/// has as many rows as the address says and says itself that it has more, so
/// that expanding one takes no row, and no file that is ticked, off the page.
#[derive(Template)]
#[template(path = "browse/nodes.html")]
pub(in crate::web) struct Nodes {
    username: String,
    nodes: Vec<Node>,
    /// The same with more rows, where there are more.
    more: Option<Browse>,
    /// They are the open folder's own, whose files can be ticked.
    top: bool,
    /// This client's own shares, which there is nothing to download from.
    mine: bool,
}

impl Nodes {
    fn size(&self, b: &u64) -> String {
        kit::size(*b)
    }
    /// Whether a file of the folder itself is among them.
    pub(super) fn has_files(&self) -> bool {
        self.nodes.iter().any(|n| matches!(n, Node::File(_)))
    }
    /// Followed as it comes near at the end of the page, and pressed above
    /// other rows, or nobody would get past it.
    fn show_more(&self) -> Option<kit::Button<'_>> {
        let button = kit::Button::quiet("Show more").href(self.more.as_ref()?);
        Some(if self.top {
            button.more()
        } else {
            button.stay()
        })
    }
}

/// The rows of the folder at `at`.
pub(in crate::web) fn tree(p: &Place, dirs: &[Directory], at: &[u8], mine: bool) -> Nodes {
    let (children, here) = level(dirs, at);
    let files = here.map_or(&[][..], |d| &d.files);
    let more = children.len() + files.len() > p.shown;
    let folders = children.into_iter().map(|c| {
        let inner = p.open.contains(&c.path);
        Node::Folder(Box::new(FolderRow {
            go: p.go(&c.path),
            toggle: p.toggle(&c.path),
            inner: inner.then(|| tree(p, dirs, &c.path, mine).draw()),
            name: c.name,
            key: Key(c.path),
            files: c.files,
        }))
    });
    let files = files.iter().map(|f| {
        let mut full = at.to_vec();
        full.push(b'\\');
        full.extend_from_slice(f.name.as_bytes());
        Node::File(FileRow {
            key: Key(full),
            name: f.name.to_string_lossy(),
            size: f.size,
            quality: quality(f),
        })
    });
    Nodes {
        username: p.username.clone(),
        nodes: folders.chain(files).take(p.shown).collect(),
        more: more.then(|| p.more()),
        top: at == p.at.as_slice(),
        mine,
    }
}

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
/// whose path and name do and whose folder did not. As many of them as the
/// address asks for, and how many there are.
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
        if hits.len() < p.found {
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
            if hits.len() < p.found {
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
pub(super) struct Found {
    pub(super) username: String,
    pub(super) hits: Vec<Hit>,
    pub(super) total: usize,
    /// The same with more of them, where there are more.
    pub(super) more: Option<Browse>,
    pub(super) mine: bool,
}

impl Found {
    fn size(&self, b: &u64) -> String {
        kit::size(*b)
    }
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
