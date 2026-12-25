//! New art for an album, chosen in its form and then previewed.

use askamastar::post;
use axum::Router;
use axum::extract::{DefaultBodyLimit, Multipart, State};
use axum::response::Response;

use super::preview::previewed;
use crate::web::state::library::action::Action;
use crate::web::state::library::art::stash;
use crate::web::{Refused, UiState, field};

/// It takes a picture, which may be larger than what is posted otherwise.
pub fn layer(router: Router<UiState>) -> Router<UiState> {
    router.layer(DefaultBodyLimit::max(crate::art::MAX_BYTES + (1 << 20)))
}

/// New art for the album open in detail, from an uploaded image or a URL,
/// which come as multipart.
#[post("/library/art/preview")]
pub struct ArtPreview {}

/// It is read and checked, kept for applying, and previewed as any other
/// action.
pub async fn art_preview(
    _: ArtPreview,
    State(s): State<UiState>,
    mut multipart: Multipart,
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
