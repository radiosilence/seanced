//! A peer's folders as the page lists them: a level at a time, or those a filter finds.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher as _};

use askama::Template;
use askama_datastar::Html;
use askamastar::Address as _;
use koan_kit_web as kit;
use slsk_engine::slsk_proto::RawStr;
use slsk_engine::slsk_proto::peer::Directory;

use super::_actions::{DownloadFile, DownloadFiles, DownloadTree};
use super::_place::{Key, Place, under, within};
use super::{Browse, ROWS};
use crate::web::{Draw, pieces};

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
    toggle: kit::Button<'static>,
    /// Its own rows, drawn when it is expanded.
    inner: Option<Html>,
}

pub(in crate::web) enum Node {
    Folder(Box<FolderRow>),
    File(FileRow),
}

/// Rows of one folder in the tree: its folders, then its files. Folders
/// expanded in the address are drawn with their own rows beneath them.
#[derive(Template)]
#[template(path = "browse/nodes.html")]
struct Nodes<'a> {
    username: &'a str,
    nodes: &'a [Node],
    /// The way to the rest of an expanded folder that has more than [`INNER`].
    all: Option<kit::Button<'static>>,
    /// They are the open folder's own, whose files can be ticked.
    top: bool,
    /// This client's own shares, which there is nothing to download from.
    mine: bool,
}

impl Nodes<'_> {
    fn size(&self, b: &u64) -> String {
        kit::size(*b)
    }
}

/// The most rows of a folder expanded in place, which ends in a link to open it
/// for the rest.
const INNER: usize = 200;

/// The first rows of the folder at `at`, as many as `most` says of how many
/// there are.
fn nodes(
    p: &Place,
    (children, here): (Vec<Child>, Option<&Directory>),
    at: &[u8],
    dirs: &[Directory],
    mine: bool,
    most: impl FnOnce(usize) -> usize,
) -> (Vec<Node>, usize) {
    let files = here.map_or(&[][..], |d| &d.files);
    let count = children.len() + files.len();
    let folders = children.into_iter().map(|c| {
        let inner = p.open.contains(&c.path);
        Node::Folder(Box::new(FolderRow {
            go: p.go(&c.path),
            toggle: toggle(p, &c, inner),
            inner: inner.then(|| expanded(p, dirs, &c.path, mine)),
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
    (folders.chain(files).take(most(count)).collect(), count)
}

/// Expands a folder in place, or collapses it. It is no submit until it is
/// pressed, which the frame sees to.
fn toggle(p: &Place, folder: &Child, is_open: bool) -> kit::Button<'static> {
    let (does, glyph) = if is_open {
        ("Collapse", kit::icon::CHEVRON_DOWN)
    } else {
        ("Expand", kit::icon::CHEVRON_RIGHT)
    };
    let button = kit::Button::quiet(format!("{does} {}", folder.name))
        .icon_only(glyph)
        .attr("aria-expanded", is_open.to_string())
        .class("size-auto min-h-0 w-[1em] flex-none text-muted");
    if is_open {
        button.attr("form", format!("shut-{}", Key(folder.path.clone())))
    } else {
        button
            .attr("form", "browse-open")
            .named(Browse::OPEN, p.rel(&folder.path))
    }
}

/// The rows of a folder expanded in place. They are no more than [`INNER`]: it
/// takes none of the open folder's off the page, and does not grow above what
/// is being read.
fn expanded(p: &Place, dirs: &[Directory], at: &[u8], mine: bool) -> Html {
    let (nodes, count) = nodes(p, level(dirs, at), at, dirs, mine, |_| INNER);
    let all = (count > INNER).then(|| {
        let all = kit::Button::quiet(format!("Show all {count}"));
        all.href(p.go(at))
    });
    let username = &p.username;
    Nodes {
        username,
        nodes: &nodes,
        all,
        top: false,
        mine,
    }
    .draw()
}

/// A list that can be thousands long, as [`pieces`] has it.
#[derive(Template)]
#[template(path = "browse/long.html")]
pub(super) struct Long {
    /// Its rows, or those at its head.
    head: Html,
    pieces: Vec<Html>,
    /// How many rows it has.
    total: usize,
    /// The link to all of them, where these are not.
    rest: Option<Html>,
    /// Which list it is, whatever is expanded in it and however much is drawn.
    list: Browse,
    /// The same with more of them, where there are more than the address says.
    more: Option<Browse>,
}

impl Long {
    /// `rows` of the `count` there are, which `draw` draws some of.
    fn of<T>(
        p: &Place,
        rows: &[T],
        count: usize,
        most: usize,
        version: u64,
        draw: impl Fn(&[T]) -> Html,
    ) -> Self {
        let total = count.min(most);
        let whole = p.address().whole(true);
        let (head, rest) = rows.split_at(rows.len().min(pieces::HEAD));
        Self {
            head: draw(head),
            pieces: rest.chunks(pieces::PIECE).map(draw).collect(),
            total,
            list: whole.whole(false).open(Vec::new()).shown(ROWS).found(ROWS),
            rest: (rows.len() < total).then(|| whole.rest(pieces::REST, version)),
            more: (count > total).then(|| p.more()),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.total == 0
    }
}

/// How many of `count` rows are drawn, where the address asks for `most`.
fn drawn(p: &Place, count: usize, most: usize) -> usize {
    let total = count.min(most);
    if p.whole {
        total
    } else {
        total.min(pieces::HEAD)
    }
}

/// The rows of the open folder, and whether files of its own are among them.
pub(super) fn folder(p: &Place, dirs: &[Directory], mine: bool) -> (Long, bool) {
    let level = level(dirs, &p.at);
    let has_files = level.0.len() < p.shown && level.1.is_some_and(|d| !d.files.is_empty());
    let (nodes, count) = nodes(p, level, &p.at, dirs, mine, |count| {
        drawn(p, count, p.shown)
    });
    let username = &p.username;
    let draw = |nodes: &[Node]| {
        Nodes {
            username,
            nodes,
            all: None,
            top: true,
            mine,
        }
        .draw()
    };
    let version = version(p, dirs, mine);
    (
        Long::of(p, &nodes, count, p.shown, version, draw),
        has_files,
    )
}

/// What the filter finds, and how much that is.
pub(super) fn filtered(p: &Place, dirs: &[Directory], mine: bool) -> (Long, usize) {
    let (mut hits, total) = found(p, dirs);
    hits.truncate(drawn(p, total, p.found));
    let username = &p.username;
    let draw = |hits: &[Hit]| {
        Hits {
            username,
            hits,
            mine,
        }
        .draw()
    };
    let version = version(p, dirs, mine);
    (Long::of(p, &hits, total, p.found, version, draw), total)
}

/// Another once anything that is drawn of `dirs` at `p` is.
fn version(p: &Place, dirs: &[Directory], mine: bool) -> u64 {
    let mut version = DefaultHasher::new();
    mine.hash(&mut version);
    for d in dirs {
        let name = d.name.as_bytes();
        if !within(name, &p.at) {
            continue;
        }
        (name, d.files.len()).hash(&mut version);
        if !p.filter.is_empty() || name == p.at || p.open.contains(name) {
            for f in &d.files {
                (f.name.as_bytes(), f.size, quality(f)).hash(&mut version);
            }
        }
    }
    version.finish()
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

/// Rows of what the filter found.
#[derive(Template)]
#[template(path = "browse/hits.html")]
struct Hits<'a> {
    username: &'a str,
    hits: &'a [Hit],
    mine: bool,
}

impl Hits<'_> {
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
