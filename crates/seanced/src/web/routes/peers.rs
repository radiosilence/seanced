//! Banning a peer, which every page that names one has a button for: search
//! results, uploads, profiles, shares and job cards.

use askamastar::{Back, RouterExt as _, Said, post, said};
use axum::Router;
use axum::extract::State;
use koan_kit_web as kit;

use crate::web::{Refused, UiState};

pub(in crate::web) fn router() -> Router<UiState> {
    Router::new().handle(set_ban)
}

/// Bans a peer, or no longer does.
#[post("/peers/{username}/banned/{banned}")]
struct SetBan {
    username: String,
    banned: bool,
}

/// A Ban button for a peer, or Unban once banned. Banning asks first: it
/// refuses the peer everything and stops them being downloaded from.
pub(in crate::web) fn ban_button(username: &str, banned: bool) -> kit::Button<'static> {
    let button = if banned {
        kit::Button::quiet("Unban")
    } else {
        kit::Button::quiet("Ban")
            .bad()
            .confirm("Ban this user?", "Ban")
            .detail("They get nothing more from you, and nothing is downloaded from them.")
    };
    button.post(SetBan::at(username, !banned))
}

async fn set_ban(
    State(s): State<UiState>,
    back: Back,
    SetBan { username, banned }: SetBan,
) -> Result<(Said, Back), Refused> {
    crate::social::bans::set_ban(&s.app, &username, banned).await?;
    if banned {
        return Ok((said(format!("Banned {username}")), back));
    }
    let engine = s.app.session.engine();
    if let Some(pattern) = engine.and_then(|e| e.ban_pattern_for(&username)) {
        return Err(Refused::because(format!(
            "{username} is still banned by the pattern {pattern}; remove it on the Bans page"
        )));
    }
    Ok((said(format!("Unbanned {username}")), back))
}
