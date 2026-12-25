//! What is read into the page by asking for it, the pictures in it, and what closes a form again.

use askamastar::get;
use axum::response::Response;

use super::slot_or_lib;

/// What is read into an open album, or above the list, by asking for it: it
/// is the browser's once there, so the page being drawn again leaves it.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Drawer {
    Art,
    Retag,
    Edit,
    Preview,
}

impl Drawer {
    pub const ALL: [Self; 4] = [Self::Art, Self::Retag, Self::Edit, Self::Preview];

    fn word(self) -> &'static str {
        match self {
            Self::Art => "art",
            Self::Retag => "retag",
            Self::Edit => "edit",
            Self::Preview => "preview",
        }
    }

    /// Empties it, wherever `slot` has one.
    pub fn close(self, slot: &str) -> axum::response::sse::Event {
        askama_datastar::clear(&format!("#{slot}-{}", self.word())).into()
    }
}

/// Closes a preview or a form.
#[get("/library/close/{slot}/{part}")]
pub struct Dismiss {
    slot: String,
    part: Drawer,
}

pub async fn dismiss(Dismiss { slot, part }: Dismiss) -> Response {
    askama_datastar::events([part.close(slot_or_lib(&slot))])
}
