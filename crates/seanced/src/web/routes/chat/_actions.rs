//! Joining a room, leaving it, and saying something in a conversation.

use askamastar::{Address as _, Back, post};
use axum::extract::State;
use axum::response::{Redirect, Result};

use super::{Chat, Kind};
use crate::web::{Refused, UiState, filled};

/// Says something in a conversation.
#[post("/chat/{kind}/{name}/say")]
pub(in crate::web) struct Say {
    kind: Kind,
    name: String,
    message: String,
}

pub(in crate::web) async fn say(
    State(s): State<UiState>,
    back: Back,
    Say {
        kind,
        name,
        message,
    }: Say,
) -> Result<Redirect, Refused> {
    let message = filled(&message, "Nothing to send.")?;
    let social = &s.app.social;
    match kind {
        Kind::Pm => {
            let token = social.preview("pm", &name, message);
            social.send_message(&token, &name, message).await?;
        }
        Kind::Room => {
            let token = social.preview("room", &name, message);
            social.say(&token, &name, message)?;
        }
    }
    Ok(back.or(&Chat::with(kind, &name)))
}

/// Joins a room, and opens it.
#[post("/chat/join")]
pub(in crate::web) struct Join {
    room: String,
}

pub(in crate::web) async fn join(
    State(s): State<UiState>,
    Join { room }: Join,
) -> Result<Redirect, Refused> {
    s.app.social.join_room(&room).await?;
    Ok(Chat::with(Kind::Room, &room).redirect())
}

#[post("/chat/leave")]
pub(in crate::web) struct Leave {
    room: String,
}

pub(in crate::web) async fn leave(
    State(s): State<UiState>,
    Leave { room }: Leave,
) -> Result<Redirect, Refused> {
    s.app.social.leave_room(&room).await?;
    Ok(Chat::at().redirect())
}
