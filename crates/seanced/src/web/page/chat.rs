//! The Chat tab: rooms, private messages and buddies. The open conversation
//! is in the address, and what is said in it shows as it is said. Sending
//! goes through the same preview-then-confirm tokens the API uses, with the
//! Send button as the confirmation.

use askama::Template;
use askama_datastar::Html;
use askamastar::{Address as _, Back, Changes, Page, get, post, view};
use axum::extract::State;
use axum::response::{IntoResponse as _, Response, Result};
use koan_kit_web as kit;
use serde::{Deserialize, Serialize};

use super::Tab;
use crate::App;
use crate::live::{self, Topic};
use crate::social::RoomLine;
use crate::web::layout::Frame;
use crate::web::{Draw, UiState, accepted, failed};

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
    thread: Html,
    side: Html,
    rooms: Html,
}

impl Page for Chat {
    type Cx = State<UiState>;
    type View = ChatView;

    /// The thread is drawn first: drawing a private conversation marks it
    /// read, which the lists and the nav then reflect.
    async fn load(&self, s: &State<UiState>) -> Result<ChatView> {
        let at = self.name(self.name.trim());
        let thread = at.kind.filter(|_| !at.name.is_empty());
        let thread = thread.map(|kind| (kind, at.name.as_str()));
        let html = match thread {
            Some((kind, name)) => ThreadView::of(&s.app, kind, name).await.draw(),
            None => Html::new(),
        };
        let side = Side::of(&s.app).await.draw();
        let frame = Frame::of(&s.app, Tab::Chat).await?;
        Ok(ChatView {
            frame: match thread {
                Some((_, name)) => frame.heading(name.to_string()),
                None => frame,
            },
            thread: html,
            side,
            rooms: Rooms::matching(&s.app, &self.rooms).draw(),
            at,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([
            Topic::Account,
            Topic::Messages,
            Topic::Rooms,
            Topic::Buddies,
        ]))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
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
#[derive(Template)]
#[template(path = "chat/side.html")]
struct Side {
    rooms: Vec<(String, usize)>,
    conversations: Vec<Conversation>,
    buddies: Vec<Buddy>,
    error: Option<String>,
}

impl Side {
    async fn of(app: &App) -> Self {
        let rooms = app
            .social
            .rooms(0)
            .into_iter()
            .map(|(name, members, _)| (name, members.len()))
            .collect();
        let result = async {
            let mut conversations: Vec<Conversation> = app
                .social
                .conversations()
                .await?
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
            let buddies = app
                .social
                .buddies()
                .await?
                .into_iter()
                .map(|(username, note, status, _)| {
                    use slsk_engine::slsk_proto::server::UserStatus as S;
                    Buddy {
                        username,
                        note,
                        status: match status {
                            Some(S::Online) => "online",
                            Some(S::Away) => "away",
                            Some(S::Offline) => "offline",
                            None => "unknown",
                        },
                    }
                })
                .collect();
            anyhow::Ok((conversations, buddies))
        }
        .await;
        match result {
            Ok((conversations, buddies)) => Self {
                rooms,
                conversations,
                buddies,
                error: None,
            },
            Err(e) => Self {
                rooms,
                conversations: Vec::new(),
                buddies: Vec::new(),
                error: Some(format!("{e:#}")),
            },
        }
    }
    fn ago(&self, c: &Conversation) -> kit::Time<'static> {
        crate::web::ago(c.at)
    }
}

/// The most rooms drawn; the server lists thousands, and a name typed
/// narrows them.
const ROOMS: usize = 100;

/// The public rooms, most populated first.
#[derive(Template)]
#[template(path = "chat/rooms.html")]
struct Rooms {
    rooms: Vec<(String, u32)>,
    /// Rooms that match but are not drawn.
    hidden: usize,
    /// Whether the server has sent its list at all.
    listed: bool,
    /// What was typed, when no room is called just that: joining makes it.
    new: Option<String>,
}

impl Rooms {
    /// Those whose names hold `filter`.
    fn matching(app: &App, filter: &str) -> Self {
        let all = app.social.room_list();
        let listed = !all.is_empty();
        let typed = filter.trim();
        let new = !typed.is_empty() && !all.iter().any(|(name, _)| name == typed);
        let filter = typed.to_lowercase();
        let mut rooms: Vec<_> = all
            .into_iter()
            .filter(|(name, _)| filter.is_empty() || name.to_lowercase().contains(&filter))
            .collect();
        let hidden = rooms.len().saturating_sub(ROOMS);
        rooms.truncate(ROOMS);
        Self {
            rooms,
            hidden,
            listed,
            new: new.then(|| typed.to_string()),
        }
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

/// What has been said in a conversation, newest first, so the latest is
/// under the composer without scrolling.
#[derive(Template)]
#[template(path = "chat/lines.html")]
struct Lines {
    lines: Vec<Line>,
    note: Option<String>,
}

impl Lines {
    /// Drawing a private conversation marks it read: the person is looking at it.
    async fn of(app: &App, kind: Kind, with: &str) -> Self {
        match kind {
            Kind::Room => match app.social.rooms(LINES).into_iter().find(|r| r.0 == with) {
                Some((_, _, lines)) => Self {
                    note: lines
                        .is_empty()
                        .then(|| "Nothing said since joining.".into()),
                    lines: lines
                        .into_iter()
                        .rev()
                        .map(
                            |RoomLine {
                                 at,
                                 username,
                                 message,
                             }| Line {
                                who: username,
                                body: message,
                                ours: false,
                                at,
                            },
                        )
                        .collect(),
                },
                None => Self {
                    lines: Vec::new(),
                    note: Some("Not in this room yet; joining can take a moment.".into()),
                },
            },
            Kind::Pm => {
                let _ = app.social.mark_read(with).await;
                match app.social.messages(with, LINES as i64).await {
                    Ok(rows) => Self {
                        note: rows.is_empty().then(|| "No messages yet.".into()),
                        lines: rows
                            .into_iter()
                            .rev()
                            .map(|(body, ours, at)| Line {
                                who: if ours { "you".into() } else { with.to_string() },
                                body,
                                ours,
                                at,
                            })
                            .collect(),
                    },
                    Err(e) => Self {
                        lines: Vec::new(),
                        note: Some(format!("{e:#}")),
                    },
                }
            }
        }
    }
    fn at(&self, l: &Line) -> kit::Time<'static> {
        crate::web::ago(l.at)
    }
}

/// The open conversation: who it is with, what can be done, the composer
/// and what has been said.
#[derive(Template)]
#[template(path = "chat/thread.html")]
struct ThreadView {
    kind: Kind,
    name: String,
    /// A private conversation's is a buddy.
    buddy: bool,
    members: Vec<String>,
    lines: Html,
}

impl ThreadView {
    fn card(&self) -> kit::Card<'_> {
        let card = kit::Card::new(&self.name);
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

    async fn of(app: &App, kind: Kind, name: &str) -> Self {
        let members = match kind {
            Kind::Room => {
                let mut rooms = app.social.rooms(0).into_iter();
                rooms.find(|r| r.0 == name).map(|r| r.1).unwrap_or_default()
            }
            Kind::Pm => Vec::new(),
        };
        Self {
            kind,
            name: name.to_string(),
            buddy: kind == Kind::Pm && app.social.is_buddy(name).await,
            members,
            lines: Lines::of(app, kind, name).await.draw(),
        }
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
