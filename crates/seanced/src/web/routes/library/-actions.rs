//! What is done to albums. An action is previewed, and then applied in the background.

use axum::Router;
use axum::extract::DefaultBodyLimit;

use crate::web::UiState;

/// These take the path of each album ticked, of all in the library at most.
pub fn layer(router: Router<UiState>) -> Router<UiState> {
    router.layer(DefaultBodyLimit::max(32 << 20))
}
