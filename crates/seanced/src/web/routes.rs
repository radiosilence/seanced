//! The addresses of the web UI, each in the file that is named for it:
//! `routes/library.rs` has the page at `/library`, and `routes/jobs/id.rs` the
//! one at `/jobs/{id}`. The names are askamastar's; see
//! [Files](askamastar::reference#files) in its reference.
//!
//! | In a page's folder | Has |
//! |---|---|
//! | `_actions.rs` | what is done there: every POST below the page's address |
//! | `_reads.rs` | what is read into the page, pictures included: every GET that is not a page |
//! | `_parts.rs` | what of the page changes on its own |
//! | any other `_name.rs` | what the others use, and no address |
//!
//! `__root.rs` is what every page has around it.

use axum::Router;

use super::UiState;

pub(in crate::web) mod __root;
mod activity;
mod bans;
pub(in crate::web) mod browse;
pub(in crate::web) mod buddies;
pub(in crate::web) mod chat;
pub(in crate::web) mod index;
pub(in crate::web) mod jobs {
    pub(in crate::web) mod id;
}
pub(in crate::web) mod library;
pub(in crate::web) mod peers;
pub(in crate::web) mod profile;
pub(in crate::web) mod search;
mod settings;
pub(in crate::web) mod triage;
mod uploads;
mod wishlist;

pub(in crate::web) fn router() -> Router<UiState> {
    Router::new()
        .merge(__root::router())
        .merge(activity::router())
        .merge(bans::router())
        .merge(browse::router())
        .merge(buddies::router())
        .merge(chat::router())
        .merge(index::router())
        .merge(jobs::id::router())
        .merge(library::router())
        .merge(peers::router())
        .merge(profile::router())
        .merge(search::router())
        .merge(settings::router())
        .merge(triage::router())
        .merge(uploads::router())
        .merge(wishlist::router())
}
