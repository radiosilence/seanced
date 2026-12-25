//! What is read into the page by asking for it, the pictures in it, and what closes a form again.

use askamastar::get;
use axum::response::Response;

use super::slot_or_lib;

pub(in crate::web) mod art;
pub(in crate::web) mod edit;
pub(in crate::web) mod releases;

/// What is read into an open album, or above the list, by asking for it: it
/// is the browser's once there, so the page being drawn again leaves it.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(in crate::web) enum Drawer {
    Art,
    Retag,
    Edit,
    Preview,
}

impl Drawer {
    pub(in crate::web) const ALL: [Self; 4] = [Self::Art, Self::Retag, Self::Edit, Self::Preview];

    fn word(self) -> &'static str {
        match self {
            Self::Art => "art",
            Self::Retag => "retag",
            Self::Edit => "edit",
            Self::Preview => "preview",
        }
    }

    /// Empties it, wherever `slot` has one.
    pub(in crate::web) fn close(self, slot: &str) -> axum::response::sse::Event {
        askama_datastar::clear(&format!("#{slot}-{}", self.word())).into()
    }
}

/// Closes a preview or a form.
#[get("/library/close/{slot}/{part}")]
pub(in crate::web) struct Dismiss {
    slot: String,
    part: Drawer,
}

pub(in crate::web) async fn dismiss(Dismiss { slot, part }: Dismiss) -> Response {
    askama_datastar::events([part.close(slot_or_lib(&slot))])
}
