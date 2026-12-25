//! What goes on in the library without anybody asking, and what is kept of it
//! for the pages that show it.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};

pub(in crate::web) mod action;
pub(in crate::web) mod art;
pub(in crate::web) mod change;
pub(in crate::web) mod filter;
pub(in crate::web) mod runs;
pub(in crate::web) mod shelf;
pub(in crate::web) mod small;

/// An album's id in the page: the same for the same path in every render,
/// so a result lands on its own row whatever has moved around it.
pub(in crate::web) fn key(path: &str) -> String {
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    format!("{:016x}", h.finish())
}

pub(in crate::web) fn rel<'a>(root: &str, p: &'a str) -> &'a str {
    p.strip_prefix(root)
        .map(|r| r.trim_start_matches('/'))
        .unwrap_or(p)
}
