//! The pictures in profiles.

use askamastar::get;
use axum::extract::State;
use axum::response::{IntoResponse as _, Response};

use crate::web::UiState;

/// A profile picture: this account's own, or a peer's from their last answer.
#[get("/profile/picture")]
pub(in crate::web) struct Picture {
    username: String,
    /// Changes with the picture, so a cached copy of an old one is never shown.
    v: String,
}

pub(super) fn picture_href(username: &str, bytes: &[u8]) -> String {
    Picture::at()
        .username(username)
        .v(crate::web::fingerprint(bytes))
        .to_string()
}

pub(in crate::web) async fn picture(
    State(s): State<UiState>,
    Picture { username, .. }: Picture,
) -> Response {
    let bytes = match s.app.session.engine() {
        Some(e) if e.username() == username => e.profile().picture.map(|p| p.to_vec()),
        _ => s
            .peers
            .info
            .answer(&username)
            .and_then(Result::ok)
            .and_then(|i| i.picture.as_ref().map(|p| p.to_vec())),
    };
    match bytes {
        Some(b) => crate::web::picture(b, true),
        None => http::StatusCode::NOT_FOUND.into_response(),
    }
}
