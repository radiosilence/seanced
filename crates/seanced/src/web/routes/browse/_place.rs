//! Where in a peer's shares the page is: folders and files as the address names them, and those open in the tree.

use std::collections::BTreeSet;

use axum::response::Result;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

use super::{Browse, ROWS};

/// A folder or file by its path on the peer, `\`-separated bytes that are
/// not always UTF-8, as addresses and forms name it: the base64 of them. The
/// top is empty, and written `-` where an address needs something.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(in crate::web) struct Key(pub(in crate::web) Vec<u8>);

const TOP: &str = "-";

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

impl From<Key> for String {
    fn from(Key(path): Key) -> Self {
        if path.is_empty() {
            return TOP.into();
        }
        URL_SAFE_NO_PAD.encode(path)
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&String::from(self.clone()))
    }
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
    /// The most rows drawn of the open folder.
    pub(in crate::web) shown: usize,
    /// The most drawn of what the filter finds.
    pub(in crate::web) found: usize,
    /// All of those are drawn, and not the head of the list alone.
    pub(in crate::web) whole: bool,
}

/// `path` lies below `dir`, at any depth.
pub(super) fn under(path: &[u8], dir: &[u8]) -> bool {
    if dir.is_empty() {
        return !path.is_empty();
    }
    path.len() > dir.len() && path.starts_with(dir) && path[dir.len()] == b'\\'
}

/// `path` is `dir` or lies below it.
pub(super) fn within(path: &[u8], dir: &[u8]) -> bool {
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
            shown: q.shown,
            found: q.found,
            whole: q.whole,
        }
    }

    pub(super) fn rel(&self, path: &[u8]) -> String {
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

    /// The page at this place, which draws the head of its list.
    pub(in crate::web) fn address(&self) -> Browse {
        Browse::at()
            .username(&self.username)
            .key(Key(self.at.clone()))
            .open(self.open.iter().map(|p| self.rel(p)).collect::<Vec<_>>())
            .filter(&self.filter)
            .shown(self.shown)
            .found(self.found)
    }

    /// The same with more rows drawn, of the tree or of what the filter finds.
    pub(in crate::web) fn more(&self) -> Browse {
        let mut p = self.clone();
        let rows = if p.filter.is_empty() {
            &mut p.shown
        } else {
            &mut p.found
        };
        *rows = rows.saturating_add(ROWS);
        p.address()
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
            shown: ROWS,
            found: ROWS,
            whole: false,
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

/// The folder a file or folder is in; the top for one at the top.
pub(super) fn parent(path: &[u8]) -> &[u8] {
    path.iter()
        .rposition(|b| *b == b'\\')
        .map_or(&[][..], |i| &path[..i])
}
