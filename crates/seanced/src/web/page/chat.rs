//! The Chat tab: rooms, private messages and buddies. The open conversation
//! is in the address, and what is said in it shows as it is said. Sending
//! goes through the same preview-then-confirm tokens the API uses, with the
//! Send button as the confirmation.

use askamastar::{Address as _, Back, Changes, Live, Page, Part, get, post, view};
use axum::extract::State;
use axum::response::{IntoResponse as _, Response, Result};
use koan_kit_web as kit;
use serde::{Deserialize, Serialize};

use super::Tab;
use super::profile::status_word;
use crate::live::{self, Topic};
use crate::social::RoomLine;
use crate::web::layout::Frame;
use crate::web::{UiState, accepted, failed, unread};

/// The conversation open, if any.
#[get("/chat")]
pub(in crate::web) struct Chat {
    kind: Option<Kind>,
    name: String,
    /// What the public rooms' names are narrowed to.
    rooms: String,
}

impl Chat {
    pub(in crate::web) fn with(kind: Kind, name: &str) -> Self {
        Self::at().kind(Some(kind)).name(name)
    }
}

#[view("chat/page.html")]
pub(in crate::web) struct ChatView {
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
            frame: if thread.is_some() {
                frame.heading(at.name.clone())
            } else {
                frame
            },
            thread,
            side: Side::live((), s).await?,
            rooms: Rooms::live(at.rooms.trim().to_string(), s).await?,
            at,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([Topic::Account]))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(in crate::web) enum Kind {
    Room,
    Pm,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Self::Room => "room",
            Self::Pm => "pm",
        }
    }
}

struct Conversation {
    username: String,
    last: String,
    ours: bool,
    at: chrono::DateTime<chrono::Utc>,
    unread: i64,
}

struct Buddy {
    username: String,
    note: String,
    status: &'static str,
}

/// The rooms joined, the private conversations and the buddies.
#[view("chat/side.html")]
struct Side {
    rooms: Vec<(String, usize)>,
    conversations: Vec<Conversation>,
    buddies: Vec<Buddy>,
    /// That nobody is signed in, whose messages and buddies these would be.
    error: Option<String>,
}

impl Part for Side {
    type Key = ();
    type Cx = UiState;

    fn key(&self) {}

    async fn load((): (), s: &UiState) -> Result<Self> {
        let social = &s.app.social;
        if let Err(e) = s.app.session.require() {
            return Ok(Self {
                rooms: Vec::new(),
                conversations: Vec::new(),
                buddies: Vec::new(),
                error: Some(format!("{e:#}")),
            });
        }
        let (conversations, buddies) =
            tokio::try_join!(social.conversations(), social.buddies()).map_err(unread)?;
        let mut conversations: Vec<Conversation> = conversations
            .into_iter()
            .map(|(username, last, ours, at, unread)| Conversation {
                username,
                last,
                ours,
                at,
                unread,
            })
            .collect();
        conversations.sort_by_key(|c| std::cmp::Reverse(c.at));
        Ok(Self {
            rooms: social
                .rooms(0)
                .into_iter()
                .map(|(name, members, _)| (name, members.len()))
                .collect(),
            conversations,
            buddies: buddies
                .into_iter()
                .map(|(username, note, status, _)| Buddy {
                    username,
                    note,
                    status: status.map_or("unknown", status_word),
                })
                .collect(),
            error: None,
        })
    }

    fn changes((): (), _: &UiState) -> Changes {
        live::follow([
            Topic::Account,
            Topic::Messages,
            Topic::Rooms,
            Topic::Buddies,
        ])
    }
}

impl Side {
    fn ago(&self, c: &Conversation) -> kit::Time<'static> {
        crate::web::ago(c.at)
    }
}

/// The most rooms drawn; the server lists thousands, and a name typed
/// narrows them.
const ROOMS: usize = 100;

/// The public rooms whose names hold what was typed, most populated first.
#[view("chat/rooms.html")]
struct Rooms {
    typed: String,
    rooms: Vec<(String, u32)>,
    /// Rooms that match but are not drawn.
    hidden: usize,
    /// Whether the server has sent its list at all.
    listed: bool,
    /// No room is called just what was typed: joining makes it.
    new: bool,
}

impl Part for Rooms {
    type Key = String;
    type Cx = UiState;

    fn key(&self) -> String {
        self.typed.clone()
    }

    async fn load(typed: String, s: &UiState) -> Result<Self> {
        let mut rooms = s.app.social.room_list();
        let listed = !rooms.is_empty();
        let new = !typed.is_empty() && !rooms.iter().any(|(name, _)| *name == typed);
        let filter = typed.to_lowercase();
        rooms.retain(|(name, _)| name.to_lowercase().contains(&filter));
        let hidden = rooms.len().saturating_sub(ROOMS);
        rooms.truncate(ROOMS);
        Ok(Self {
            typed,
            rooms,
            hidden,
            listed,
            new,
        })
    }

    fn changes(_: String, _: &UiState) -> Changes {
        live::follow([Topic::PublicRooms])
    }
}

struct Line {
    who: String,
    body: String,
    ours: bool,
    at: chrono::DateTime<chrono::Utc>,
}

/// The most lines drawn of a conversation.
const LINES: usize = 200;

/// The open conversation: who it is with, what can be done, the composer
/// and what has been said, newest first, so the latest is under the composer
/// without scrolling.
#[view("chat/thread.html")]
struct Thread {
    kind: Kind,
    name: String,
    /// A private conversation's is a buddy.
    buddy: bool,
    members: Vec<String>,
    lines: Vec<Line>,
    /// Why there are no lines.
    note: Option<String>,
}

impl Part for Thread {
    type Key = (Kind, String);
    type Cx = UiState;

    fn key(&self) -> Self::Key {
        (self.kind, self.name.clone())
    }

    /// Loading a private conversation marks it read: the person is looking at it.
    async fn load((kind, name): Self::Key, s: &UiState) -> Result<Self> {
        let social = &s.app.social;
        let mut thread = Self {
            kind,
            name,
            buddy: false,
            members: Vec::new(),
            lines: Vec::new(),
            note: None,
        };
        let name = &thread.name;
        match kind {
            Kind::Room => match social.rooms(LINES).into_iter().find(|r| r.0 == *name) {
                Some((_, members, lines)) => {
                    thread.note = lines
                        .is_empty()
                        .then(|| "Nothing said since joining.".into());
                    thread.members = members;
                    let line = |l: RoomLine| Line {
                        who: l.username,
                        body: l.message,
                        ours: false,
                        at: l.at,
                    };
                    thread.lines = lines.into_iter().rev().map(line).collect();
                }
                None => {
                    thread.note = Some("Not in this room yet; joining can take a moment.".into());
                }
            },
            Kind::Pm => {
                if let Err(e) = s.app.session.require() {
                    thread.note = Some(format!("{e:#}"));
                    return Ok(thread);
                }
                social.mark_read(name).await.map_err(unread)?;
                let said = social.messages(name, LINES as i64).await.map_err(unread)?;
                thread.buddy = social.is_buddy(name).await;
                thread.note = said.is_empty().then(|| "No messages yet.".into());
                let line = |(body, ours, at)| Line {
                    who: if ours { "you".into() } else { name.clone() },
                    body,
                    ours,
                    at,
                };
                thread.lines = said.into_iter().rev().map(line).collect();
            }
        }
        Ok(thread)
    }

    fn changes((kind, name): Self::Key, _: &UiState) -> Changes {
        match kind {
            Kind::Room => live::follow([Topic::Account, Topic::Room(name)]),
            Kind::Pm => live::follow([Topic::Account, Topic::MessagesWith(name), Topic::Buddies]),
        }
    }
}

impl Thread {
    fn card(&self) -> kit::Card<'_> {
        let card = kit::Card::new(&self.name).id("thread");
        match self.kind {
            Kind::Pm => card
                .href(crate::web::profile_href(&self.name))
                .trailing("private"),
            Kind::Room => card.trailing("room"),
        }
    }

    fn private(&self) -> bool {
        self.kind == Kind::Pm
    }

    fn at(&self, l: &Line) -> kit::Time<'static> {
        crate::web::ago(l.at)
    }
}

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
) -> Response {
    let message = message.trim();
    if message.is_empty() {
        return failed(&anyhow::anyhow!("Nothing to send."));
    }
    let social = &s.app.social;
    let result = match kind {
        Kind::Pm => {
            let token = social.preview("pm", &name, message);
            social.send_message(&token, &name, message).await
        }
        Kind::Room => {
            let token = social.preview("room", &name, message);
            social.say(&token, &name, message)
        }
    };
    match result {
        Ok(()) => back.or(&Chat::with(kind, &name)).into_response(),
        Err(e) => failed(&e),
    }
}

/// Joins a room, and opens it.
#[post("/chat/join")]
pub(in crate::web) struct Join {
    room: String,
}

pub(in crate::web) async fn join(State(s): State<UiState>, Join { room }: Join) -> Response {
    match s.app.social.join_room(&room).await {
        Ok(()) => Chat::with(Kind::Room, &room).redirect().into_response(),
        Err(e) => failed(&e),
    }
}

#[post("/chat/leave")]
pub(in crate::web) struct Leave {
    room: String,
}

pub(in crate::web) async fn leave(State(s): State<UiState>, Leave { room }: Leave) -> Response {
    match s.app.social.leave_room(&room).await {
        Ok(()) => Chat::at().redirect().into_response(),
        Err(e) => failed(&e),
    }
}

#[post("/buddies")]
pub(in crate::web) struct AddBuddy {
    username: String,
    #[default(String::new())]
    note: String,
}

pub(in crate::web) async fn add_buddy(
    State(s): State<UiState>,
    back: Back,
    AddBuddy { username, note }: AddBuddy,
) -> Response {
    let username = username.trim();
    if username.is_empty() {
        return failed(&anyhow::anyhow!("Say who to add."));
    }
    match s.app.social.add_buddy(username, note.trim()).await {
        Ok(()) => back.or(&Chat::at()).into_response(),
        Err(e) => failed(&e),
    }
}

/// Makes a peer a buddy, or no longer one, from wherever they are shown.
#[post("/buddies/{username}/{buddy}")]
pub(in crate::web) struct SetBuddy {
    username: String,
    buddy: bool,
}

pub(in crate::web) async fn set_buddy(
    State(s): State<UiState>,
    SetBuddy { username, buddy }: SetBuddy,
) -> Response {
    let done = if buddy {
        s.app.social.add_buddy(&username, "").await
    } else {
        s.app.social.remove_buddy(&username).await
    };
    match done {
        Ok(()) => accepted(),
        Err(e) => failed(&e),
    }
}

/// The button that makes `username` a buddy, or no longer one.
pub(in crate::web) fn buddy_button(username: &str, buddy: bool) -> kit::Button<'static> {
    kit::Button::quiet(if buddy { "Remove buddy" } else { "Add buddy" })
        .post(SetBuddy::at(username, !buddy).to_string())
}
