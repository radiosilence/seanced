//! The form that tags an album again from a release: one pasted, or one found for its files.

use askama::Template;
use askamastar::{get, view};
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use koan_kit_web as kit;

use super::super::_actions::preview::Preview;
use super::super::slot_of;
use crate::web::state::library::action::Action;
use crate::web::{Draw, UiState};

/// What an album's re-tag form shows of the releases that fit its files.
enum Search {
    Unasked,
    Asking,
    Failed(String),
    Found {
        candidates: Vec<sift::Candidate>,
        review: Option<String>,
    },
}

#[view("library/releases.html")]
pub(in crate::web) struct ReleasesView {
    path: String,
    slot: String,
    discogs: bool,
    search: Search,
}

impl ReleasesView {
    fn paste_input(&self) -> kit::Input<'static> {
        let hint = if self.discogs {
            "MusicBrainz or Discogs link"
        } else {
            "MusicBrainz link"
        };
        kit::Input::text("pasted")
            .label(hint)
            .placeholder(hint)
            .autocomplete("off")
            .class("basis-full")
    }
}

/// The releases found for an album's files, inside its re-tag form: drawn
/// alone while the search runs, so a link pasted meanwhile is kept.
#[derive(Template)]
#[template(path = "library/found.html")]
struct FoundView {
    slot: String,
    discogs: bool,
    search: Search,
}

/// The form to re-tag an album from a pasted release.
#[get("/library/album/releases")]
pub(in crate::web) struct Releases {
    path: String,
}

pub(in crate::web) async fn releases(
    State(s): State<UiState>,
    Releases { path }: Releases,
) -> ReleasesView {
    ReleasesView {
        slot: slot_of(&path),
        path,
        discogs: s.app.jobs.discogs(),
        search: Search::Unasked,
    }
}

/// The same form with the releases MusicBrainz (and Discogs, when enabled)
/// has for the album's files, closest first, to pick from.
#[get("/library/album/releases/search")]
pub(in crate::web) struct FindReleases {
    path: String,
}

pub(in crate::web) async fn find_releases(
    State(s): State<UiState>,
    FindReleases { path }: FindReleases,
) -> Response {
    let slot = slot_of(&path);
    askama_datastar::stream(async_stream::stream! {
        let discogs = s.app.jobs.discogs();
        let mut view = FoundView { slot, discogs, search: Search::Asking };
        yield crate::web::patch(&view.draw());
        view.search = match s.app.library.rematch(&path).await {
            Ok(r) => Search::Found { candidates: r.candidates, review: r.review },
            Err(e) => Search::Failed(format!("{e:#}")),
        };
        yield crate::web::patch(&view.draw());
    })
    .into_response()
}
