//! What of the page changes on its own: the lists beside the conversation, the public rooms and the conversation open.

use askamastar::{Address as _, Changes, Part, view};
use axum::response::Result;
use koan_kit_web as kit;

use super::_actions::{Join, Leave, Say};
use super::{Chat, Kind};
use crate::live::{self, Topic};
use crate::social::RoomLine;
use crate::web::routes::buddies::AddBuddy;
use crate::web::state::peers::status_word;
use crate::web::{UiState, read};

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
#[derive(Default)]
pub(in crate::web) struct Side {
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
                error: Some(format!("{e:#}")),
                ..Self::default()
            });
        }
        let (conversations, buddies) =
            tokio::try_join!(read(social.conversations()), read(social.buddies()))?;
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
pub(in crate::web) struct Rooms {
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
pub(in crate::web) struct Thread {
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
                read(social.mark_read(name)).await?;
                let said = read(social.messages(name, LINES as i64)).await?;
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
