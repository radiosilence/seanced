//! Album art: the covers, large and small, and the form in which new art is chosen.

use askamastar::{get, view};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use koan_kit_web as kit;

use super::super::_actions::preview::ArtPreview;
use super::super::slot_of;
use super::{Dismiss, Drawer};
use crate::web::state::library::art::stashed;
use crate::web::state::library::key;
use crate::web::state::library::shelf::files;
use crate::web::state::library::small::CLEAR;
use crate::web::{UiState, picture};

/// Where an open album's art is chosen: a file or a URL.
#[get("/library/album/art")]
pub(in crate::web) struct ArtForm {
    path: String,
}

#[view("library/art_form.html")]
pub(in crate::web) struct ArtFormView {
    slot: String,
    path: String,
}

impl ArtFormView {
    fn image_input(&self) -> kit::Input<'static> {
        kit::Input::new(kit::InputKind::File, "image").attr("accept", "image/jpeg,image/png")
    }
}

pub(in crate::web) async fn art_form(ArtForm { path }: ArtForm) -> ArtFormView {
    let slot = slot_of(&path);
    ArtFormView { slot, path }
}

#[get("/library/album/cover")]
pub(in crate::web) struct Cover {
    path: String,
    v: String,
}

/// An album's cover: its leading cover image, or the front cover embedded
/// in its first file. Only albums the library's index holds are served. A
/// versioned address names one version of the art, so it is kept for good.
pub(in crate::web) async fn cover(State(s): State<UiState>, Cover { path, v }: Cover) -> Response {
    let Ok(Some((bytes, _))) = s.app.library.cover(&path).await else {
        return http::StatusCode::NOT_FOUND.into_response();
    };
    picture(bytes, !v.is_empty())
}

/// An image previewed as an album's new art.
#[get("/library/art/pending/{token}")]
pub(in crate::web) struct PendingArt {
    token: String,
}

pub(in crate::web) async fn pending_art(
    State(s): State<UiState>,
    PendingArt { token }: PendingArt,
) -> Response {
    match stashed(&s.art, &token) {
        Some(image) => picture(image.bytes.clone(), true),
        None => http::StatusCode::NOT_FOUND.into_response(),
    }
}

/// A browser shows the one it has at once, and asks behind it whether that is still the cover.
const CACHED: &str = "private, max-age=0, stale-while-revalidate=31536000";

/// The answer where there is no saying what the cover is: the album has moved, or could not be read. It is not kept, and
/// is asked for again after a few minutes.
fn unknown() -> Response {
    let about = [
        (header::CACHE_CONTROL, "private, max-age=300"),
        (header::CONTENT_TYPE, "image/gif"),
    ];
    (about, CLEAR).into_response()
}

/// The small cover of the album at `path`, drawn as large as its class says. `changed` is when its art last did, by which
/// an open page asks for another.
pub(in crate::web) fn small(path: &str, changed: i64) -> kit::Artwork<'static> {
    kit::Artwork::new(SmallCover::at(key(path)).v(changed).to_string())
        .lazy(true)
        .watched(false)
}

/// Named by the album's key, which its row has too: thousands of paths written once more would add a fifth to the list.
#[get("/library/cover/{album}")]
pub(in crate::web) struct SmallCover {
    album: String,
    v: i64,
}

pub(in crate::web) async fn small_cover(
    State(s): State<UiState>,
    headers: HeaderMap,
    SmallCover { album, .. }: SmallCover,
) -> Response {
    let library = &s.app.library;
    let Ok(Some(path)) = library.path_of(|path| key(path) == album).await else {
        return unknown();
    };
    let stamp = files(&path).await;
    let tag = format!("\"{stamp:016x}\"");
    let has = headers.get(header::IF_NONE_MATCH);
    let has = has.and_then(|has| has.to_str().ok());
    let about = [
        (header::CACHE_CONTROL, CACHED.to_string()),
        (header::ETAG, tag.clone()),
    ];
    if has.is_some_and(|has| has.contains(&tag)) {
        return (StatusCode::NOT_MODIFIED, about).into_response();
    }
    let picture = match s.small.kept(&album, stamp).await {
        Some(picture) => picture,
        None => match s.small.made(library, &path).await {
            Ok(picture) => {
                if let Err(e) = s.small.keep(&album, stamp, &picture).await {
                    tracing::warn!(error = %e, "could not keep a small cover");
                }
                picture
            }
            Err(e) => {
                tracing::warn!(album = path, error = format!("{e:#}"), "no small cover");
                return unknown();
            }
        },
    };
    let Some(kind) = crate::art::mime_of(&picture) else {
        return unknown();
    };
    (about, [(header::CONTENT_TYPE, kind)], picture).into_response()
}
