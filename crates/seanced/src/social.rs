//! The social half of the client: private messages, rooms, buddies, the
//! wishlist and interests.
//!
//! The server keeps none of this across a session — rooms joined, users
//! watched and interests are forgotten on disconnect — so what should outlast
//! one is in the database and re-sent on every login. Room chatter is kept in
//! memory, a bounded tail per room: it is ephemeral on the network too.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use dashmap::DashMap;
use parking_lot::Mutex;
use rusqlite::{OptionalExtension, params};
use slsk_engine::slsk_proto::server::{FromServer, ToServer, UserStatus};
use slsk_engine::{Engine, Event, Status};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::db;
use crate::folders::Filter;
use crate::jobs::Jobs;
use crate::live::{self, Topic, Watched};
use crate::session::Session;

/// The open wish searched least recently.
pub(crate) const NEXT_WISH: &str =
    "SELECT id, query, lossless, grab, searched_at, job_id, found FROM wishes
             WHERE account = ?1 AND job_id IS NULL ORDER BY searched_at NULLS FIRST LIMIT 1";

/// Unread messages for an account.
pub(crate) const UNREAD: &str =
    "SELECT count(*) FROM messages WHERE account = ?1 AND NOT read AND NOT outgoing";

/// Whether anything from one peer is unread.
pub(crate) const PEER_UNREAD: &str =
    "SELECT 1 FROM messages WHERE account = ?1 AND peer = ?2 AND NOT read AND NOT outgoing LIMIT 1";

/// A conversation, newest first.
pub(crate) const THREAD: &str = "SELECT body, outgoing, at FROM messages WHERE account = ?1 AND peer = ?2 ORDER BY at DESC LIMIT ?3";

/// One row per peer: the latest message and how many are unread. With
/// max(), SQLite takes the other columns from the row holding the maximum,
/// read off `messages_peer`; the unread are counted once per peer off
/// `messages_unread`.
pub(crate) const CONVERSATIONS: &str = "SELECT peer, body, outgoing, max(at) AS at,
                    (SELECT count(*) FROM messages u
                     WHERE u.account = ?1 AND u.peer = m.peer AND NOT u.read AND NOT u.outgoing)
             FROM messages m WHERE account = ?1 GROUP BY peer ORDER BY peer";

const ROOM_TAIL: usize = 500;
/// How long a preview stays confirmable.
const NONCE_TTL: Duration = Duration::from_secs(900);

#[derive(Clone, async_graphql::SimpleObject)]
pub struct RoomLine {
    pub at: chrono::DateTime<chrono::Utc>,
    pub username: String,
    pub message: String,
}

#[derive(Default)]
struct Room {
    members: BTreeSet<String>,
    lines: VecDeque<RoomLine>,
}

pub struct Social {
    db: crate::db::Db,
    session: Arc<Session>,
    jobs: Arc<Jobs>,
    rooms: Watched<HashMap<String, Room>>,
    room_list: Watched<Vec<(String, u32)>>,
    statuses: DashMap<String, (UserStatus, bool)>,
    /// Seconds between wishlist searches, as the server sets it.
    wishlist_interval: AtomicU64,
    /// When the next wishlist search is due.
    next_wish: Watched<Option<chrono::DateTime<chrono::Utc>>>,
    nonces: Nonces,
    /// When each peer's anti-bot challenge was last answered.
    answered: Mutex<HashMap<String, Instant>>,
    /// Room lines that say this account's name.
    mentions: broadcast::Sender<Mention>,
}

/// A line that says this account's name, and the room it was said in.
#[derive(Clone)]
pub struct Mention {
    pub room: String,
    pub line: RoomLine,
}

/// Whether `text` says `name`, as a word of its own and in any case.
fn says(text: &str, name: &str) -> bool {
    let (text, name) = (text.to_lowercase(), name.to_lowercase());
    let part_of_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    !name.is_empty()
        && text.match_indices(&name).any(|(at, _)| {
            !part_of_word(text[..at].chars().next_back())
                && !part_of_word(text[at + name.len()..].chars().next())
        })
}

/// Whether anything asked of `peer` has yet to come: queued, on its way, or
/// refused.
fn owes(engine: &Engine, peer: &str) -> bool {
    engine
        .downloads()
        .iter()
        .any(|d| d.username == peer && !matches!(d.state, "completed" | "cancelled"))
}

/// How long before the same peer's check is answered again.
const CHALLENGE_EVERY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Words a check asks with, each followed by what to send back.
const ASKS: &[&str] = &[
    "type", "say", "write", "send", "reply", "respond", "answer", "enter",
];
/// Words between the ask and the answer: `type the word "x"`, `reply with "x"`.
const FILLER: &[&str] = &[
    "me",
    "back",
    "in",
    "with",
    "the",
    "word",
    "words",
    "phrase",
    "code",
    "password",
    "following",
    "text",
    "exactly",
    "this",
    "only",
    "chat",
];
/// What follows an unquoted answer for it to count: `type download in this chat`.
const HERE: &[&str] = &[
    "in this chat",
    "in the chat",
    "in chat",
    "here",
    "to me",
    "back",
    "in pm",
    "in private",
];
/// A message is taken for a check only if it says something like one: a
/// word starting with one of these (`verify`, `verification`)…
const CHECK_STEMS: &[&str] = &["human", "prove", "verif", "whitelist", "robot", "captcha"];
/// …or one of these words.
const CHECK_WORDS: &[&str] = &["bot", "bots"];
/// …or where it wants its answer, which much else says too.
const PLACE_STEMS: &[&str] = &["chat"];
const PLACE_WORDS: &[&str] = &["here"];
/// Words that turn an ask round: `do not reply with "ok"`.
const NEGATIONS: &[&str] = &["not", "don't", "dont", "never"];
/// How long after answering before the refused files are asked for again:
/// the answer goes through the server, the request straight to the peer, and
/// a request that overtakes the answer is refused again.
const RETRY_AFTER_ANSWER: Duration = Duration::from_secs(10);

/// Whether `lower` has a word that begins with one of `stems`, or that is one
/// of `words`.
fn has_word(lower: &str, stems: &[&str], words: &[&str]) -> bool {
    let within = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let starts = |at: usize| !within(lower[..at].chars().next_back());
    let ends = |at: usize| !within(lower[at..].chars().next());
    let mut stems = stems.iter().flat_map(|s| lower.match_indices(s));
    let mut words = words.iter().flat_map(|w| lower.match_indices(w));
    stems.any(|(at, _)| starts(at)) || words.any(|(at, w)| starts(at) && ends(at + w.len()))
}

/// Whether `message` reads as an anti-bot check, whatever it wants done: some
/// want a sum, or a page visited. Not as the thanks for passing one.
fn reads_as_check(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    challenge_token(message).is_some()
        || has_word(&lower, CHECK_STEMS, CHECK_WORDS) && !lower.contains("verified")
}

/// What an anti-bot check asks to be sent back: `type "ABBCCC" in this chat`,
/// `say > please give it to me < in this chat`, `type the word download here`.
/// `None` unless the message reads as a check, carries no link, and the
/// answer is 1–48 characters of letters, digits, spaces and `-_!?,'`. The
/// answer is the only thing taken from the message.
fn challenge_token(message: &str) -> Option<String> {
    // ASCII-only, so byte offsets in `lower` are offsets in `message`.
    let lower = message.to_ascii_lowercase();
    let starts_word = |i: usize| {
        !lower[..i]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric())
    };
    let ends_word = |i: usize| {
        !lower[i..]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric())
    };
    let word_at = |i: usize, len: usize| starts_word(i) && ends_word(i + len);
    let signed =
        has_word(&lower, CHECK_STEMS, CHECK_WORDS) || has_word(&lower, PLACE_STEMS, PLACE_WORDS);
    if ["http", "www.", "://"].iter().any(|l| lower.contains(l)) || !signed {
        return None;
    }
    let mut asks: Vec<usize> = ASKS
        .iter()
        .flat_map(|a| {
            lower
                .match_indices(a)
                .filter(|(i, _)| {
                    word_at(*i, a.len())
                        && !lower[..*i]
                            .split_whitespace()
                            .next_back()
                            .is_some_and(|w| NEGATIONS.contains(&w))
                })
                .map(|(i, _)| i + a.len())
        })
        .collect();
    asks.sort_unstable();
    asks.into_iter()
        .find_map(|at| answer_after(message, &lower, at))
}

/// The answer an ask ending at `at` wants: the quoted text after it, past
/// any filler words, or a single unquoted word followed by one of [`HERE`].
fn answer_after(message: &str, lower: &str, mut at: usize) -> Option<String> {
    loop {
        at += lower[at..].len()
            - lower[at..]
                .trim_start_matches(|c: char| c.is_whitespace() || ":,-".contains(c))
                .len();
        let rest = &message[at..];
        let open = rest.chars().next()?;
        let close = match open {
            '"' => '"',
            '\'' => '\'',
            '`' => '`',
            '*' => '*',
            '\u{201c}' => '\u{201d}',
            '\u{2018}' => '\u{2019}',
            '\u{ab}' => '\u{bb}',
            '>' => '<',
            '<' => '>',
            '[' => ']',
            _ => '\0',
        };
        if close != '\0' {
            let inner = &rest[open.len_utf8()..];
            let end = inner.find(close)?;
            return valid(inner[..end].trim());
        }
        let len = rest
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(rest.len());
        if len == 0 {
            return None;
        }
        let word = &lower[at..at + len];
        at += len;
        if FILLER.contains(&word) {
            continue;
        }
        let after = lower[at..].trim_start();
        return HERE
            .iter()
            .any(|h| after.starts_with(h))
            .then(|| valid(&rest[..len]))
            .flatten();
    }
}

fn valid(answer: &str) -> Option<String> {
    let ok = (1..=48).contains(&answer.len())
        && answer.chars().any(|c| c.is_ascii_alphanumeric())
        && answer
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " -_!?,'".contains(c));
    ok.then(|| answer.to_string())
}

impl Social {
    pub fn new(db: crate::db::Db, session: Arc<Session>, jobs: Arc<Jobs>) -> Arc<Self> {
        Arc::new(Self {
            db,
            session,
            jobs,
            rooms: Default::default(),
            room_list: Default::default(),
            statuses: DashMap::new(),
            wishlist_interval: AtomicU64::new(720),
            next_wish: Default::default(),
            nonces: Nonces::default(),
            answered: Mutex::new(HashMap::new()),
            mentions: broadcast::channel(16).0,
        })
    }

    fn engine(&self) -> Result<Engine> {
        Ok(self.session.require()?.clone())
    }

    /// Follow the engine's events for as long as the process runs, starting
    /// whenever an account first appears.
    pub fn spawn(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            let engine = loop {
                if let Some(e) = me.session.engine() {
                    break e.clone();
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            };
            if matches!(*engine.status().borrow(), Status::LoggedIn { .. }) {
                me.on_login(&engine).await;
            }
            let mut events = engine.events();
            loop {
                match events.recv().await {
                    Ok(Event::Status(Status::LoggedIn { .. })) => me.on_login(&engine).await,
                    Ok(Event::Status(_)) => {}
                    Ok(Event::Server(msg)) => me.on_server(&engine, &msg).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(n, "social events lagged")
                    }
                    Err(_) => return,
                }
            }
        });
        let me = self.clone();
        tokio::spawn(async move { me.wishlist_loop().await });
    }

    async fn on_login(&self, engine: &Engine) {
        let account = engine.username();
        self.rooms.write(|rooms| {
            rooms.clear();
            [Topic::Rooms]
        });
        let _ = engine.send(ToServer::RoomList);
        let rooms = {
            let account = account.clone();
            self.db
                .run(move |c| {
                    c.prepare_cached("SELECT name FROM rooms WHERE account = ?1")?
                        .query_map(params![account], |r| r.get(0))?
                        .collect::<db::Result<Vec<String>>>()
                })
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "could not read the rooms to rejoin");
                    Vec::new()
                })
        };
        for room in rooms {
            let _ = engine.send(ToServer::JoinRoom {
                room,
                private: false,
            });
        }
        for username in self.buddy_names(&account).await {
            let _ = engine.send(ToServer::WatchUser { username });
        }
        let interests = self
            .db
            .run(move |c| {
                c.prepare_cached("SELECT item, liked FROM interests WHERE account = ?1")?
                    .query_map(params![account], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<db::Result<Vec<(String, bool)>>>()
            })
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "could not read the interests to send");
                Vec::new()
            });
        for (item, liked) in interests {
            let _ = engine.send(if liked {
                ToServer::AddThingILike { item }
            } else {
                ToServer::AddThingIHate { item }
            });
        }
    }

    async fn on_server(&self, engine: &Engine, msg: &FromServer) {
        match msg {
            FromServer::MessageUser {
                username, message, ..
            } => {
                // One that is answered here is for nobody to read.
                let answer = self.answer_challenge(engine, username, message);
                let read = answer.is_some();
                let (account, peer, body) = (engine.username(), username.clone(), message.clone());
                if let Err(e) = self
                    .db
                    .run(move |c| {
                        c.execute(
                            "INSERT INTO messages (account, peer, outgoing, body, read) VALUES (?1, ?2, FALSE, ?3, ?4)",
                            params![account, peer, body, read],
                        )
                    })
                    .await
                {
                    tracing::warn!(peer = %username, error = %e, "could not keep a private message");
                }
                if let Some(answer) = answer {
                    self.answered(engine, username, answer).await;
                }
            }
            FromServer::SayChatroom {
                room,
                username,
                message,
            } => {
                let line = RoomLine {
                    at: chrono::Utc::now(),
                    username: username.clone(),
                    message: message.clone(),
                };
                let us = engine.username();
                if *username != us && says(message, &us) {
                    // Nobody may be listening.
                    let _ = self.mentions.send(Mention {
                        room: room.clone(),
                        line: line.clone(),
                    });
                }
                self.rooms.write(|rooms| {
                    let r = rooms.entry(room.clone()).or_default();
                    if r.lines.len() >= ROOM_TAIL {
                        r.lines.pop_front();
                    }
                    r.lines.push_back(line);
                    [Topic::Room(room.clone())]
                });
            }
            FromServer::JoinRoom { room, users, .. } => self.rooms.write(|rooms| {
                rooms.entry(room.clone()).or_default().members =
                    users.iter().map(|u| u.username.clone()).collect();
                [Topic::Rooms, Topic::Room(room.clone())]
            }),
            FromServer::LeaveRoom { room } => self.rooms.write(|rooms| {
                rooms.remove(room);
                [Topic::Rooms, Topic::Room(room.clone())]
            }),
            FromServer::UserJoinedRoom { room, user } => self.rooms.write(|rooms| {
                if let Some(r) = rooms.get_mut(room) {
                    r.members.insert(user.username.clone());
                }
                [Topic::Rooms, Topic::Room(room.clone())]
            }),
            FromServer::UserLeftRoom { room, username } => self.rooms.write(|rooms| {
                if let Some(r) = rooms.get_mut(room) {
                    r.members.remove(username);
                }
                [Topic::Rooms, Topic::Room(room.clone())]
            }),
            FromServer::RoomList(list) => self.room_list.write(|rooms| {
                *rooms = list.public.clone();
                [Topic::PublicRooms]
            }),
            // Kept only for users watched, which a WatchUser reply adds:
            // only buddies are shown, and the server reports others too.
            FromServer::UserStatus {
                username,
                status,
                privileged,
            } => {
                // Only watched users are tracked; a one-off status request
                // (a profile being viewed) answers here too.
                if let Some(mut s) = self.statuses.get_mut(username) {
                    *s = (*status, *privileged);
                    drop(s);
                    live::changed([Topic::Buddies]);
                }
            }
            FromServer::WatchUser {
                username, status, ..
            } => {
                self.statuses
                    .entry(username.clone())
                    .or_insert((*status, false))
                    .0 = *status;
                live::changed([Topic::Buddies]);
            }
            FromServer::WishlistInterval { seconds } => self
                .wishlist_interval
                .store(u64::from(*seconds).max(60), Ordering::Relaxed),
            _ => {}
        }
    }

    // --- Two-step sending --------------------------------------------------

    /// A token that `confirm` will accept for exactly this message, for a
    /// while. Messages go to people; an assistant shows the user what it is
    /// about to say before it says it.
    pub fn preview(&self, kind: &str, target: &str, body: &str) -> String {
        self.nonces.preview(kind, target, body)
    }

    fn confirm(&self, token: &str, kind: &str, target: &str, body: &str) -> Result<()> {
        self.nonces.confirm(token, kind, target, body)
    }

    /// Answer a peer's anti-bot check ("type "ABBCCC" in this chat") so the
    /// downloads it is holding go ahead, and ask again for those it refused.
    ///
    /// Decided by code, never by a model: the only thing taken from the
    /// message is the short answer [`challenge_token`] allows, and it goes
    /// back to the same peer and nowhere else. Only for a peer we have downloads queued,
    /// running or refused with, and at most once a day each, so a stranger cannot make
    /// us message anyone and a peer cannot make us loop.
    ///
    /// Answers with what was sent, to be kept once the message is, or with
    /// none when the message is left for a person.
    fn answer_challenge(&self, engine: &Engine, peer: &str, message: &str) -> Option<String> {
        let token = challenge_token(message)?;
        // Refused counts: a check refuses every file until it is answered,
        // often before its message arrives.
        if !owes(engine, peer) {
            return None;
        }
        {
            let mut answered = self.answered.lock();
            if answered
                .get(peer)
                .is_some_and(|at| at.elapsed() < CHALLENGE_EVERY)
            {
                return None;
            }
            answered.retain(|_, at| at.elapsed() < CHALLENGE_EVERY);
            answered.insert(peer.to_string(), Instant::now());
        }
        let sent = engine.send(ToServer::MessageUser {
            username: peer.into(),
            message: token.clone(),
        });
        if sent.is_err() {
            // Not answered, so a repeat of the check after a reconnect is.
            self.answered.lock().remove(peer);
            return None;
        }
        tracing::info!(peer, token, "answered a peer's download check");
        Some(token)
    }

    /// Keeps the answer sent to a peer's check, and asks for its files again:
    /// a check refuses every file until it is answered, and a peer that
    /// retries by itself offers files we have marked failed, which are
    /// turned away.
    async fn answered(&self, engine: &Engine, peer: &str, answer: String) {
        let _ = self
            .record_sent(engine.username(), peer.into(), answer)
            .await;
        let (engine, peer) = (engine.clone(), peer.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(RETRY_AFTER_ANSWER).await;
            for d in engine.downloads() {
                if d.username == peer && d.state == "failed" {
                    engine.retry_download(&peer, &d.filename);
                }
            }
        });
    }

    async fn record_sent(&self, account: String, peer: String, body: String) -> db::Result<()> {
        self.db
            .run(move |c| {
                c.execute(
                    "INSERT INTO messages (account, peer, outgoing, body, read) VALUES (?1, ?2, TRUE, ?3, TRUE)",
                    params![account, peer, body],
                )?;
                Ok(())
            })
            .await
    }

    pub async fn send_message(&self, token: &str, username: &str, message: &str) -> Result<()> {
        self.confirm(token, "pm", username, message)?;
        let engine = self.engine()?;
        engine.send(ToServer::MessageUser {
            username: username.into(),
            message: message.into(),
        })?;
        self.record_sent(engine.username(), username.into(), message.into())
            .await?;
        Ok(())
    }

    pub fn say(&self, token: &str, room: &str, message: &str) -> Result<()> {
        self.confirm(token, "room", room, message)?;
        self.engine()?.send(ToServer::SayChatroom {
            room: room.into(),
            message: message.into(),
        })?;
        Ok(())
    }

    // --- Rooms ---------------------------------------------------------------

    pub async fn join_room(&self, room: &str) -> Result<()> {
        let engine = self.engine()?;
        let (account, name) = (engine.username(), room.to_string());
        self.db
            .run(move |c| {
                c.execute(
                    "INSERT INTO rooms (account, name) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
                    params![account, name],
                )
            })
            .await?;
        engine.send(ToServer::JoinRoom {
            room: room.into(),
            private: false,
        })?;
        Ok(())
    }

    pub async fn leave_room(&self, room: &str) -> Result<()> {
        let engine = self.engine()?;
        let (account, name) = (engine.username(), room.to_string());
        self.db
            .run(move |c| {
                c.execute(
                    "DELETE FROM rooms WHERE account = ?1 AND name = ?2",
                    params![account, name],
                )
            })
            .await?;
        engine.send(ToServer::LeaveRoom { room: room.into() })?;
        Ok(())
    }

    /// Joined rooms: name, members, and the last `tail` lines.
    pub fn rooms(&self, tail: usize) -> Vec<(String, Vec<String>, Vec<RoomLine>)> {
        let rooms = self.rooms.lock();
        let mut out: Vec<_> = rooms
            .iter()
            .map(|(name, r)| {
                let skip = r.lines.len().saturating_sub(tail);
                (
                    name.clone(),
                    r.members.iter().cloned().collect(),
                    r.lines.iter().skip(skip).cloned().collect(),
                )
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn room_list(&self) -> Vec<(String, u32)> {
        let mut list = self.room_list.lock().clone();
        list.sort_by_key(|r| std::cmp::Reverse(r.1));
        list
    }

    // --- Buddies -------------------------------------------------------------

    async fn buddy_names(&self, account: &str) -> Vec<String> {
        let account = account.to_string();
        self.db
            .run(move |c| {
                c.prepare_cached(
                    "SELECT username FROM buddies WHERE account = ?1 ORDER BY username",
                )?
                .query_map(params![account], |r| r.get(0))?
                .collect()
            })
            .await
            .unwrap_or_default()
    }

    pub async fn buddies(&self) -> Result<Vec<(String, String, Option<UserStatus>, bool)>> {
        let engine = self.engine()?;
        let account = engine.username();
        let rows: Vec<(String, String)> = self
            .db
            .run(move |c| {
                c.prepare_cached(
                    "SELECT username, note FROM buddies WHERE account = ?1 ORDER BY username",
                )?
                .query_map(params![account], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
            })
            .await?;
        Ok(rows
            .into_iter()
            .map(|(u, note)| {
                let s = self.statuses.get(&u).map(|s| *s);
                (u, note, s.map(|s| s.0), s.is_some_and(|s| s.1))
            })
            .collect())
    }

    pub(crate) async fn is_buddy(&self, username: &str) -> bool {
        let Ok(engine) = self.engine() else {
            return false;
        };
        let names = self.buddy_names(&engine.username()).await;
        names.iter().any(|n| n == username)
    }

    pub async fn add_buddy(&self, username: &str, note: &str) -> Result<()> {
        let engine = self.engine()?;
        let (account, buddy, note) = (engine.username(), username.to_string(), note.to_string());
        self.db
            .run(move |c| {
                c.execute(
                    "INSERT INTO buddies (account, username, note) VALUES (?1, ?2, ?3) ON CONFLICT (account, username) DO UPDATE SET note = EXCLUDED.note",
                    params![account, buddy, note],
                )
            })
            .await?;
        engine.send(ToServer::WatchUser {
            username: username.into(),
        })?;
        Ok(())
    }

    pub async fn remove_buddy(&self, username: &str) -> Result<()> {
        let engine = self.engine()?;
        let (account, buddy) = (engine.username(), username.to_string());
        self.db
            .run(move |c| {
                c.execute(
                    "DELETE FROM buddies WHERE account = ?1 AND username = ?2",
                    params![account, buddy],
                )
            })
            .await?;
        engine.send(ToServer::UnwatchUser {
            username: username.into(),
        })?;
        self.statuses.remove(username);
        Ok(())
    }

    // --- Messages ------------------------------------------------------------

    /// One row per peer: the latest message and how many are unread.
    pub async fn conversations(
        &self,
    ) -> Result<Vec<(String, String, bool, chrono::DateTime<chrono::Utc>, i64)>> {
        let account = self.engine()?.username();
        Ok(self
            .db
            .run(move |c| {
                c.prepare_cached(CONVERSATIONS)?
                    .query_map(params![account], |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            db::ts_from(&r.get::<_, String>(3)?)?,
                            r.get(4)?,
                        ))
                    })?
                    .collect()
            })
            .await?)
    }

    pub async fn messages(
        &self,
        peer: &str,
        limit: i64,
    ) -> Result<Vec<(String, bool, chrono::DateTime<chrono::Utc>)>> {
        let (account, peer) = (self.engine()?.username(), peer.to_string());
        let mut rows: Vec<(String, bool, chrono::DateTime<chrono::Utc>)> = self
            .db
            .run(move |c| {
                c.prepare_cached(THREAD)?
                    .query_map(params![account, peer, limit], |r| {
                        Ok((r.get(0)?, r.get(1)?, db::ts_from(&r.get::<_, String>(2)?)?))
                    })?
                    .collect()
            })
            .await?;
        rows.reverse();
        Ok(rows)
    }

    /// What is said of this account in the rooms it is in, from now on.
    pub fn mentions(&self) -> broadcast::Receiver<Mention> {
        self.mentions.subscribe()
    }

    /// Whether `message` is a check of `peer`'s that is left for a person: it
    /// reads as one, and the peer holds back what was asked of it. After one
    /// that was answered here, most of what they say is about that.
    pub fn is_asked(&self, peer: &str, message: &str) -> bool {
        let answered = self.answered.lock().get(peer).copied();
        let asks = match answered.is_some_and(|at| at.elapsed() < CHALLENGE_EVERY) {
            true => challenge_token(message).is_some(),
            false => reads_as_check(message),
        };
        asks && self.holds_back(peer)
    }

    /// Whether something asked of `peer` has yet to come, and nothing is
    /// coming.
    fn holds_back(&self, peer: &str) -> bool {
        self.engine().is_ok_and(|engine| {
            let mut downloads = engine.downloads().into_iter();
            owes(&engine, peer)
                && !downloads.any(|d| d.username == peer && d.state == "transferring")
        })
    }

    /// Private messages received and not yet read, across everyone.
    pub async fn unread(&self) -> Result<i64> {
        let account = self.engine()?.username();
        Ok(self
            .db
            .run(move |c| {
                c.prepare_cached(UNREAD)?
                    .query_row(params![account], |r| r.get(0))
            })
            .await?)
    }

    /// Mark a conversation read. Looked up first, off the unread index, so
    /// a conversation with nothing new costs no write.
    pub async fn mark_read(&self, peer: &str) -> Result<()> {
        let (account, peer) = (self.engine()?.username(), peer.to_string());
        self.db
            .run(move |c| {
                let unread = c
                    .prepare_cached(PEER_UNREAD)?
                    .exists(params![account, peer])?;
                if !unread {
                    return Ok(0);
                }
                c.execute(
                    "UPDATE messages SET read = TRUE WHERE account = ?1 AND peer = ?2 AND NOT read AND NOT outgoing",
                    params![account, peer],
                )
            })
            .await?;
        Ok(())
    }

    // --- Interests -----------------------------------------------------------

    pub async fn set_interest(&self, item: &str, liked: Option<bool>) -> Result<()> {
        let engine = self.engine()?;
        let account = engine.username();
        let previous: Option<bool> = {
            let (account, item) = (account.clone(), item.to_string());
            self.db
                .run(move |c| {
                    c.query_row(
                        "DELETE FROM interests WHERE account = ?1 AND item = ?2 RETURNING liked",
                        params![account, item],
                        |r| r.get(0),
                    )
                    .optional()
                })
                .await?
        };
        match previous {
            Some(true) => engine.send(ToServer::RemoveThingILike { item: item.into() })?,
            Some(false) => engine.send(ToServer::RemoveThingIHate { item: item.into() })?,
            None => {}
        }
        if let Some(liked) = liked {
            let thing = item.to_string();
            self.db
                .run(move |c| {
                    c.execute(
                        "INSERT INTO interests (account, item, liked) VALUES (?1, ?2, ?3)",
                        params![account, thing, liked],
                    )
                })
                .await?;
            engine.send(if liked {
                ToServer::AddThingILike { item: item.into() }
            } else {
                ToServer::AddThingIHate { item: item.into() }
            })?;
        }
        Ok(())
    }

    pub async fn interests(&self) -> Result<Vec<(String, bool)>> {
        let account = self.engine()?.username();
        Ok(self
            .db
            .run(move |c| {
                c.prepare_cached(
                    "SELECT item, liked FROM interests WHERE account = ?1 ORDER BY item",
                )?
                .query_map(params![account], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
            })
            .await?)
    }

    // --- Wishlist ------------------------------------------------------------

    pub async fn add_wish(&self, query: &str, lossless: bool, grab: bool) -> Result<Uuid> {
        let (account, query) = (self.engine()?.username(), query.to_string());
        let id = Uuid::new_v4();
        self.db
            .run(move |c| {
                c.execute(
                    "INSERT INTO wishes (id, account, query, lossless, grab) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, account, query, lossless, grab],
                )
            })
            .await?;
        Ok(id)
    }

    pub async fn remove_wish(&self, id: Uuid) -> Result<()> {
        self.db
            .run(move |c| c.execute("DELETE FROM wishes WHERE id = ?1", params![id]))
            .await?;
        Ok(())
    }

    pub async fn wishes(&self) -> Result<Vec<Wish>> {
        let account = self.engine()?.username();
        Ok(self
            .db
            .run(move |c| {
                c.prepare_cached("SELECT id, query, lossless, grab, searched_at, job_id, found FROM wishes WHERE account = ?1 ORDER BY created_at")?
                    .query_map(params![account], Wish::from_row)?
                    .collect()
            })
            .await?)
    }

    /// The albums wishes have become: each one's title and status, by its id.
    pub async fn granted(&self) -> Result<HashMap<Uuid, (String, String)>> {
        let account = self.engine()?.username();
        let jobs = self.db.run(move |c| {
            c.prepare_cached(
                "SELECT jobs.id, title, status FROM wishes JOIN jobs ON jobs.id = job_id WHERE wishes.account = ?1",
            )?
            .query_map(params![account], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
            .collect()
        });
        Ok(jobs.await?)
    }

    /// One wish per server-set interval, least recently searched first — the
    /// same pace the official client keeps, which is what the server expects
    /// of a wishlist.
    async fn wishlist_loop(&self) {
        loop {
            let wait = Duration::from_secs(self.wishlist_interval.load(Ordering::Relaxed));
            self.next_wish.write(|next| {
                *next = chrono::Duration::from_std(wait)
                    .ok()
                    .map(|w| chrono::Utc::now() + w);
                [Topic::Wishes]
            });
            tokio::time::sleep(wait).await;
            if let Err(e) = self.wishlist_tick().await {
                tracing::debug!(error = %e, "wishlist search skipped");
            }
        }
    }

    /// When the next wishlist search is due, once the loop has started.
    pub fn next_wish(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        *self.next_wish.lock()
    }

    async fn wishlist_tick(&self) -> Result<()> {
        let engine = self.engine()?;
        let account = engine.username();
        let Some(wish) = self
            .db
            .run(move |c| {
                c.query_row(NEXT_WISH, params![account], Wish::from_row)
                    .optional()
            })
            .await?
        else {
            return Ok(());
        };
        // Before marking it searched: a spent budget leaves the wish first in
        // line for the next tick.
        engine.pace().await?;
        let id = wish.id;
        self.db
            .run(move |c| {
                c.execute(
                    concat!(
                        "UPDATE wishes SET searched_at = ",
                        crate::db::now!(),
                        " WHERE id = ?1"
                    ),
                    params![id],
                )
            })
            .await?;
        let mut rx = engine.wishlist_search(&wish.query)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let mut responses = Vec::new();
        while let Ok(Some(r)) = tokio::time::timeout_at(deadline, rx.recv()).await {
            responses.push(r);
        }
        let filter = Filter {
            lossless: wish.lossless,
            ..Default::default()
        };
        let found = crate::folders::relevant_complete(
            crate::folders::group(&responses, &filter),
            &wish.query,
        );
        tracing::info!(query = %wish.query, folders = found.len(), "wishlist search");
        let count = found.len() as i64;
        self.db
            .run(move |c| {
                c.execute(
                    "UPDATE wishes SET found = ?2 WHERE id = ?1",
                    params![id, count],
                )
            })
            .await?;
        if wish.grab {
            let mut found = found.into_iter();
            if let Some(best) = found.next() {
                let alternates = found.take(4).map(crate::db::Alternate::from).collect();
                let job = self
                    .jobs
                    .from_folder(&best, Some(wish.query.clone()), alternates)
                    .await?;
                let job_id = job.id;
                self.db
                    .run(move |c| {
                        c.execute(
                            "UPDATE wishes SET job_id = ?2 WHERE id = ?1",
                            params![id, job_id],
                        )
                    })
                    .await?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, async_graphql::SimpleObject)]
pub struct Wish {
    pub id: Uuid,
    pub query: String,
    pub lossless: bool,
    /// Start a job for the first relevant folder found.
    pub grab: bool,
    pub searched_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The job it became, once found.
    pub job_id: Option<Uuid>,
    /// Complete copies its latest search found, none until it has searched.
    /// A wish that does not grab keeps searching; this is how it says one
    /// has turned up, for `search` to choose from.
    pub found: Option<i64>,
}

impl Wish {
    fn from_row(r: &rusqlite::Row<'_>) -> db::Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            query: r.get("query")?,
            lossless: r.get("lossless")?,
            grab: r.get("grab")?,
            searched_at: r
                .get::<_, Option<String>>("searched_at")?
                .map(|s| db::ts_from(&s))
                .transpose()?,
            job_id: r.get("job_id")?,
            found: r.get("found")?,
        })
    }
}

/// Confirmation tokens for messages previewed and not yet sent: each names
/// one message, to one target, and is good once.
#[derive(Default)]
struct Nonces(Mutex<HashMap<String, ([u8; 32], Instant)>>);

impl Nonces {
    fn preview(&self, kind: &str, target: &str, body: &str) -> String {
        let token = Uuid::new_v4().to_string();
        let mut nonces = self.0.lock();
        nonces.retain(|_, (_, at)| at.elapsed() < NONCE_TTL);
        nonces.insert(
            token.clone(),
            (fingerprint(kind, target, body), Instant::now()),
        );
        token
    }

    fn confirm(&self, token: &str, kind: &str, target: &str, body: &str) -> Result<()> {
        let (print, at) = self
            .0
            .lock()
            .remove(token)
            .context("unknown or used confirmation token: run PREVIEW again")?;
        if at.elapsed() > NONCE_TTL {
            bail!("confirmation token expired: run PREVIEW again");
        }
        if print != fingerprint(kind, target, body) {
            bail!("the message changed between PREVIEW and CONFIRM: run PREVIEW again");
        }
        Ok(())
    }
}

/// SHA-256 rather than the std hasher: a peer's message can steer the model
/// that chooses both sets of arguments, and could otherwise search for a
/// 64-bit collision and confirm a message the preview never showed. Each part
/// is length-prefixed, so moving text from one part to the next changes the
/// digest.
fn fingerprint(kind: &str, target: &str, body: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for part in [kind, target, body] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    h.finalize().into()
}

#[cfg(test)]
mod tests {

    use super::*;

    /// Checks peers have sent, as they sent them, bar a username swapped
    /// for another, and the answer each wants.
    const CHECKS: &[(&str, &str)] = &[
        (
            "To prove you are a human downloading these files, please type \"ABBCCC\" in this chat to be added to my whitelist.",
            "ABBCCC",
        ),
        (
            "ProveIt: To prove you are a human downloading these files, please type \"download\" in this chat to be added to my whitelist.",
            "download",
        ),
        (
            "ProveIt: To prove you are a human downloading these files, please type \"listener42\" in this chat to be added to my whitelist.",
            "listener42",
        ),
        (
            "To prove you are a human downloading these files, please type \"watermelon\" in this chat to be added to my whitelist. Thank you!",
            "watermelon",
        ),
        (
            "ProveIt: To prove you are a human downloading these files, please type \"Pandas are cool\" in this chat to be added to my whitelist.",
            "Pandas are cool",
        ),
        (
            "ProveIt: To prove you are a human downloading these files, please type \"fuck robots\" in this chat to be added to my whitelist.",
            "fuck robots",
        ),
        (
            "Hi: Please type the word \"download\" in this chat (without the quotes), to prove you are a human and to be added to my whitelist. Other replies will be ignored until then.",
            "download",
        ),
        (
            "To prove you are a human downloading these files, say > please daddy give it to me < in this chat to be added to my whitelist.",
            "please daddy give it to me",
        ),
    ];

    /// Other messages peers have sent: none is a check.
    const NOT_CHECKS: &[&str] = &[
        "You are verified. I will now retry your queued downloads automatically. If they do not auto-restart, please retry manually.",
        "ProveIt: You are verified. I will now retry your queued downloads automatically. If they do not auto-restart, please retry manually. [plugin in testing if bugged out send a message]",
        "Thanks. You are now verified and added to my user list. I will retry your queued download automatically. If it does not automatically restart, please re-queue it manually.",
        "Thanks very much and sorry for the hassle. Soulseek is now overrun with automated 'bots, and I have spent nearly 50 years curating this collection. I love sharing it with humans.",
        "[Automatic Message] I might be back later, I might not.",
        "System Message: You have been banned for 30 minutes. This is usually the result of doing too many operations at once. Do not flood chat rooms or private chat with many messages. Do not repeat the same text several times in a row. Do not quickly repeat a search. Do not connect and disconnect quickly. Do not connect many clients at once from the same IP. This list is by no mean exhaustive. You will be able to reconnect to the service in 30 minutes. NOTE: This is an automatic message, dont try to answer it.",
        "\u{1f916} Mensaje automatico (soy un robot, no leo respuestas). Aqui las descargas funcionan por INTERCAMBIO: para descargar hay que aportar primero. Sube musica NUEVA que yo no tenga ya, sin registro y anonimo, en tu enlace personal: https://filebin.net/0000 - Lo que ya tengo NO suma. Reviso cada tema automaticamente y lo comparo con mi coleccion. En cuanto lo revise te escribo por aqui con tu cupo de descargas.",
        "FYI, in case you want to grab it as I see you only have it in lossy mp3 to date, I just added \"The Spinster\" EP to my shares in lossless, fresh double-checked rip of a copy of the CD I recently bought on Discogs.",
        "What platform(s) does your client run on?",
        "Hey, thank you for your shares!",
        "hi me its me",
        "aaalllrriiight",
    ];

    #[test]
    fn a_check_that_wants_something_else_done_reads_as_one() {
        for message in [
            "Bot check: what is two and two?",
            "Prove you are human at https://example.com/check and I will unlock your queue",
            "To verify you're human, reply with 'letmein'",
        ] {
            assert!(reads_as_check(message), "{message}");
        }
        for message in [
            NOT_CHECKS[0],
            NOT_CHECKS[2],
            "Hey, thank you for your shares!",
            "fancy a chat?",
            "I'm here all week",
        ] {
            assert!(!reads_as_check(message), "{message}");
        }
    }

    #[test]
    fn a_name_is_said_as_a_word_of_its_own() {
        for text in [
            "ann",
            "hey Ann, got it?",
            "@ANN: thanks",
            "is that for ann?",
        ] {
            assert!(says(text, "ann"), "{text}");
        }
        for text in ["", "banned", "annual", "ann_b here", "nobody"] {
            assert!(!says(text, "ann"), "{text}");
        }
        assert!(!says("anything", ""));
    }

    #[test]
    fn every_check_peers_have_sent_is_answered() {
        for (message, answer) in CHECKS {
            assert_eq!(
                challenge_token(message).as_deref(),
                Some(*answer),
                "{message}"
            );
        }
    }

    #[test]
    fn nothing_else_peers_have_sent_is_answered() {
        for message in NOT_CHECKS {
            assert_eq!(challenge_token(message), None, "{message}");
        }
    }

    #[test]
    fn other_wordings_of_a_check_are_answered() {
        for (message, answer) in [
            ("please type \u{201c}x7Kq2\u{201d} in this chat", "x7Kq2"),
            (
                "ProveIt: To prove you are a human downloading these files, please type \"O-Hi-O\" in this chat to be added to my whitelist.",
                "O-Hi-O",
            ),
            (
                "Anti-leech: please type \"getthefiles\" in private chat to download",
                "getthefiles",
            ),
            ("To verify you're human, reply with 'letmein'", "letmein"),
            ("Bot check: send me `banana` to download", "banana"),
            ("Whitelist: type download here", "download"),
            ("Type: [ok] in chat please", "ok"),
            ("type in this chat: \"hello\"", "hello"),
            (
                "prove you're human: write \u{ab}open sesame\u{bb}",
                "open sesame",
            ),
            (
                "\u{130}\u{130}\u{130} please type \"ABBCCC\" in this chat",
                "ABBCCC",
            ),
            (
                "To prove you are human please type\n\"ABBCCC\" in this chat",
                "ABBCCC",
            ),
            (
                "Bot check: do not reply with 'ok'. Please type \"ABBCCC\" in this chat.",
                "ABBCCC",
            ),
        ] {
            assert_eq!(
                challenge_token(message).as_deref(),
                Some(answer),
                "{message}"
            );
        }
    }

    #[test]
    fn a_check_asking_for_more_than_a_short_answer_is_left() {
        for message in [
            "type \"rm -rf /\" in this chat",
            "type \"ABC\" at https://evil.example in this chat",
            "visit www.example.com and type \"ABC\" in this chat",
            "type \"\" in this chat",
            "type \"a much longer sentence than any check would ever ask anyone to type\" in this chat",
            "to prove you are human, type the answer to 2+2 in this chat",
            "prove you are human by uploading something",
            "please type \"ABBCCC\" somewhere",
            "Could you send me 'Unknown Pleasures' too? There's no rush.",
            "I'd approve of that, say 'cheers' about it",
            &format!("bot check: type {} here", "A".repeat(5000)),
        ] {
            assert_eq!(challenge_token(message), None, "{message}");
        }
    }

    #[test]
    fn a_confirmation_matches_only_what_was_previewed_and_only_once() {
        let nonces = Nonces::default();
        let token = nonces.preview("pm", "bob", "hi");
        assert!(nonces.confirm(&token, "pm", "bob", "hi!").is_err());
        let token = nonces.preview("pm", "bob", "hi");
        assert!(nonces.confirm(&token, "room", "bob", "hi").is_err());
        let token = nonces.preview("pm", "bob", "hi");
        assert!(nonces.confirm(&token, "pm", "alice", "hi").is_err());
        let token = nonces.preview("pm", "bob", "hi");
        nonces.confirm(&token, "pm", "bob", "hi").unwrap();
        assert!(nonces.confirm(&token, "pm", "bob", "hi").is_err());
        assert!(nonces.confirm("made-up", "pm", "bob", "hi").is_err());
    }

    #[test]
    fn a_fingerprint_is_the_sha256_of_the_length_prefixed_arguments() {
        use sha2::{Digest, Sha256};
        let mut want = Vec::new();
        for part in ["pm", "bob", "hi"] {
            want.extend((part.len() as u64).to_le_bytes());
            want.extend(part.as_bytes());
        }
        let want: [u8; 32] = Sha256::digest(&want).into();
        assert_eq!(fingerprint("pm", "bob", "hi"), want);
        assert_ne!(
            fingerprint("pm", "bo", "bhi"),
            fingerprint("pm", "bob", "hi")
        );
    }

    #[test]
    fn a_token_is_spent_even_when_the_arguments_do_not_match() {
        let nonces = Nonces::default();
        let token = nonces.preview("pm", "bob", "hi");
        assert!(nonces.confirm(&token, "pm", "bob", "other").is_err());
        assert!(nonces.confirm(&token, "pm", "bob", "hi").is_err());
    }
}

pub(crate) mod bans;
