//! Album art: the pictures served, and new art from when it is chosen until it is applied.

use std::collections::HashMap;

use askama::Template;
use askamastar::{get, post};
use axum::extract::State;
use axum::response::{IntoResponse, Response, Result};
use koan_kit_web as kit;

use super::plan::{Action, previewed};
use super::{Dismiss, Part, key, slot_of};
use crate::art::{AlbumArt, Image};
use crate::web::{Draw, Refused, UiState, field};

/// Where an open album's art is chosen: a file or a URL.
#[get("/library/album/art")]
pub(in crate::web) struct ArtForm {
    path: String,
}

#[derive(Template)]
#[template(path = "library/art_form.html")]
struct ArtFormView {
    slot: String,
    path: String,
}

impl ArtFormView {
    fn image_input(&self) -> kit::Input<'static> {
        kit::Input::new(kit::InputKind::File, "image").attr("accept", "image/jpeg,image/png")
    }
}

pub(in crate::web) async fn art_form(ArtForm { path }: ArtForm) -> Response {
    let slot = slot_of(&path);
    crate::web::one(ArtFormView { slot, path }.draw())
}

/// The address of the album's cover, when it has one, versioned by the
/// file it comes from so a browser keeps it until the art changes. The
/// file is the one [`crate::library::Library::cover`] serves: the leading
/// cover image, or else the first file with a picture embedded.
pub(super) fn cover_url(art: &AlbumArt) -> Option<String> {
    let source = match art.cover_files.first() {
        Some(c) => std::path::Path::new(&art.path).join(&c.name),
        None => {
            let mut with: Vec<&str> = art
                .files
                .iter()
                .filter(|f| !f.pictures.is_empty())
                .map(|f| f.file.as_str())
                .collect();
            with.sort();
            std::path::Path::new(&art.path).join(with.first()?)
        }
    };
    let meta = std::fs::metadata(&source).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let version = key(&format!("{}:{}:{modified}", source.display(), meta.len()));
    Some(Cover::at().path(&art.path).v(version).to_string())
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
    image_response(bytes, !v.is_empty())
}

pub(in crate::web) fn image_response(bytes: Vec<u8>, immutable: bool) -> Response {
    let Some(mime) = crate::art::mime_of(&bytes) else {
        return http::StatusCode::NOT_FOUND.into_response();
    };
    let cache = if immutable {
        "private, max-age=31536000, immutable"
    } else {
        "private, no-cache"
    };
    (
        [
            (http::header::CONTENT_TYPE, mime),
            (http::header::CACHE_CONTROL, cache),
        ],
        bytes,
    )
        .into_response()
}

/// Album art previewed and not yet applied, by token: what applying writes
/// is the image the preview showed, not a second fetch of its URL.
pub(in crate::web) type ArtStash = std::sync::Arc<
    parking_lot::Mutex<HashMap<String, (std::time::Instant, std::sync::Arc<Image>)>>,
>;

/// How long a previewed image waits to be applied, and how many wait.
const ART_KEPT: std::time::Duration = std::time::Duration::from_secs(3600);

pub(in crate::web) const ART_HELD: usize = 4;

pub(in crate::web) fn stash(art: &ArtStash, image: Image) -> String {
    let mut held = art.lock();
    held.retain(|_, (at, _)| at.elapsed() < ART_KEPT);
    while held.len() >= ART_HELD {
        let Some(oldest) = held
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        held.remove(&oldest);
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    held.insert(
        token.clone(),
        (std::time::Instant::now(), std::sync::Arc::new(image)),
    );
    token
}

pub(in crate::web) fn stashed(art: &ArtStash, token: &str) -> Option<std::sync::Arc<Image>> {
    art.lock()
        .get(token)
        .filter(|(at, _)| at.elapsed() < ART_KEPT)
        .map(|(_, i)| i.clone())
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
        Some(image) => image_response(image.bytes.clone(), true),
        None => http::StatusCode::NOT_FOUND.into_response(),
    }
}

/// New art for the album open in detail, from an uploaded image or a URL,
/// which come as multipart.
#[post("/library/art/preview")]
pub(in crate::web) struct ArtPreview {}

/// It is read and checked, kept for applying, and previewed as any other
/// action.
pub(in crate::web) async fn art_preview(
    _: ArtPreview,
    State(s): State<UiState>,
    mut multipart: axum::extract::Multipart,
) -> Result<Response, Refused> {
    let mut form = Vec::new();
    let mut upload = Vec::new();
    while let Some(field) = multipart.next_field().await? {
        let name = field.name().unwrap_or_default().to_string();
        if name == "image" {
            upload = field.bytes().await?.to_vec();
        } else {
            form.push((name, field.text().await?));
        }
    }
    let url = field(&form, "url").map(str::trim).unwrap_or_default();
    let image = if !upload.is_empty() {
        s.app.library.prepare_art(&upload)?
    } else if !url.is_empty() {
        s.app.library.fetch_art(url).await?
    } else {
        return Err(Refused::because("choose an image file or give its URL"));
    };
    form.push(("art".into(), stash(&s.art, image)));
    previewed(s, Action::SetArt, form).await
}

/// A picture embedded in a file, as a person reads it.
pub(super) fn picture(p: &crate::art::Picture) -> String {
    let kind = match p.kind.as_str() {
        "CoverFront" => "front cover",
        "CoverBack" => "back cover",
        "Other" => "other",
        k => k,
    };
    let mut parts = vec![kind.to_string()];
    if let Some(m) = &p.mime {
        parts.push(m.trim_start_matches("image/").to_uppercase());
    }
    if let (Some(w), Some(h)) = (p.width, p.height) {
        parts.push(format!("{w}×{h}"));
    }
    parts.push(kit::size(p.bytes as u64));
    parts.join(", ")
}
