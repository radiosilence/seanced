//! The Soulseek account that is signed in, from the status line.

use askamastar::{Back, post};
use axum::extract::State;
use axum::response::{Redirect, Result};

use crate::web::routes::index::Downloads;
use crate::web::{Refused, UiState};

/// Signs in to Soulseek.
#[post("/account")]
pub(super) struct Account {
    username: String,
    password: String,
}

pub(super) async fn account(
    State(s): State<UiState>,
    back: Back,
    Account { username, password }: Account,
) -> Result<Redirect, Refused> {
    let username = username.trim();
    if username.is_empty() || password.is_empty() {
        return Err(Refused::because("Give both the username and the password."));
    }
    s.app.session.use_account(username, &password).await?;
    let _ = s.app.jobs.resume().await;
    Ok(back.or(&Downloads::at()))
}

#[post("/reconnect")]
pub(super) struct Reconnect {}

pub(super) async fn reconnect(State(s): State<UiState>, back: Back, _: Reconnect) -> Back {
    if let Some(e) = s.app.session.engine() {
        e.reconnect();
    }
    back
}
