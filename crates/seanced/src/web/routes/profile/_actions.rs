//! Saving this account's profile, and asking a peer for theirs again.

use anyhow::Context as _;
use askamastar::{Back, Said, post, said};
use axum::extract::{Multipart, State};
use axum::response::Result;

use crate::live::{self, Topic};
use crate::web::{Refused, UiState};

/// Asks a peer and the server again rather than using the answers kept.
#[post("/profile/{username}/refresh")]
pub(in crate::web) struct Refresh {
    username: String,
}

pub(in crate::web) async fn refresh(
    State(s): State<UiState>,
    back: Back,
    Refresh { username }: Refresh,
) -> Back {
    s.peers.info.forget(&username);
    s.peers.server.forget(&username);
    back
}

/// Saves this account's description and picture, which come as multipart.
#[post("/profile")]
pub(in crate::web) struct Save {}

/// The picture is kept as it was unless a new one is uploaded or `clear` is
/// ticked.
pub(in crate::web) async fn save(
    _: Save,
    State(s): State<UiState>,
    back: Back,
    mut multipart: Multipart,
) -> Result<(Said, Back), Refused> {
    let engine = s
        .app
        .session
        .engine()
        .context("Sign in to Soulseek first.")?;
    let mut description = None;
    let mut upload = Vec::new();
    let mut clear = false;
    while let Some(field) = multipart.next_field().await? {
        match field.name().unwrap_or_default() {
            "description" => description = Some(field.text().await?),
            "picture" => upload = field.bytes().await?.to_vec(),
            "clear" => clear = !field.text().await?.is_empty(),
            _ => {}
        }
    }
    let current = engine.profile();
    let picture = if !upload.is_empty() {
        let read = tokio::task::spawn_blocking(move || crate::art::avatar(&upload));
        Some(read.await??.into())
    } else if clear {
        None
    } else {
        current.picture
    };
    let profile = slsk_engine::Profile {
        description: description
            .map(|d| d.replace("\r\n", "\n").trim().to_string())
            .unwrap_or(current.description),
        picture,
    };
    crate::db::save_profile(
        &s.app.db,
        &engine.username(),
        &profile.description,
        profile.picture.as_deref(),
    )
    .await?;
    engine.set_profile(profile);
    live::changed([Topic::Profile]);
    Ok((said("Profile saved."), back))
}
