//! Who is a buddy, which Chat lists, and every page that shows a peer has a button for.

use askamastar::{Back, post};
use axum::extract::State;
use axum::response::{Redirect, Result};
use koan_kit_web as kit;

use crate::web::routes::chat::Chat;
use crate::web::{Refused, UiState, filled};

#[post("/buddies")]
pub struct AddBuddy {
    username: String,
    #[default(String::new())]
    note: String,
}

pub async fn add_buddy(
    State(s): State<UiState>,
    back: Back,
    AddBuddy { username, note }: AddBuddy,
) -> Result<Redirect, Refused> {
    let username = filled(&username, "Say who to add.")?;
    s.app.social.add_buddy(username, note.trim()).await?;
    Ok(back.or(&Chat::at()))
}

/// Makes a peer a buddy, or no longer one, from wherever they are shown.
#[post("/buddies/{username}/{buddy}")]
pub struct SetBuddy {
    username: String,
    buddy: bool,
}

pub async fn set_buddy(
    State(s): State<UiState>,
    back: Back,
    SetBuddy { username, buddy }: SetBuddy,
) -> Result<Back, Refused> {
    if buddy {
        s.app.social.add_buddy(&username, "").await?;
    } else {
        s.app.social.remove_buddy(&username).await?;
    }
    Ok(back)
}

/// The button that makes `username` a buddy, or no longer one.
pub fn buddy_button(username: &str, buddy: bool) -> kit::Button<'static> {
    kit::Button::quiet(if buddy { "Remove buddy" } else { "Add buddy" })
        .post(SetBuddy::at(username, !buddy))
}
