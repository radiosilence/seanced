//! The Chat tab: rooms, private messages and buddies. The open conversation
//! is in the address, and what is said in it shows as it is said. Sending
//! goes through the same preview-then-confirm tokens the API uses, with the
//! Send button as the confirmation.

use askamastar::{Address as _, Changes, Live, Page, Part as _, get, view};
use axum::extract::State;
use axum::response::Result;
use koan_kit_web as kit;
use serde::{Deserialize, Serialize};

use crate::live::{self, Topic};
use crate::web::UiState;
use crate::web::routes::__root::{Frame, Tab};

use super::_parts::{Rooms, Side, Thread};

/// The conversation open, if any.
#[get("/chat")]
pub struct Chat {
    kind: Option<Kind>,
    name: String,
    /// What the public rooms' names are narrowed to.
    rooms: String,
}

impl Chat {
    pub fn with(kind: Kind, name: &str) -> Self {
        Self::at().kind(Some(kind)).name(name)
    }
}

#[view("chat/page.html")]
pub struct ChatView {
    frame: Frame,
    at: Chat,
    thread: Option<Live<Thread>>,
    side: Live<Side>,
    rooms: Live<Rooms>,
}

impl Page for Chat {
    type Cx = State<UiState>;
    type View = ChatView;

    async fn load(&self, s: &State<UiState>) -> Result<ChatView> {
        let at = self.name(self.name.trim());
        // First, since loading a private conversation marks it read, which the
        // lists and the nav then say.
        let thread = match at.kind.filter(|_| !at.name.is_empty()) {
            Some(kind) => Some(Thread::live((kind, at.name.clone()), s).await?),
            None => None,
        };
        let frame = Frame::of(&s.app, Tab::Chat).await?;
        Ok(ChatView {
            frame: frame.heading(thread.is_some().then(|| at.name.clone())),
            thread,
            side: Side::live((), s).await?,
            rooms: Rooms::live(at.rooms.trim().to_string(), s).await?,
            at,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Changes {
        live::follow([Topic::Account])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Room,
    Pm,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Self::Room => "room",
            Self::Pm => "pm",
        }
    }
}
