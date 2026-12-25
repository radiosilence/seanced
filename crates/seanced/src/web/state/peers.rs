//! What the UI asks of peers, and of the server about them. Each answer takes
//! seconds and is kept a while.

use std::sync::Arc;
use std::time::Duration;

use slsk_engine::slsk_proto::peer::{Directory, UserInfo};
use slsk_engine::slsk_proto::server::{FromServer, ToServer, UserStats, UserStatus};
use slsk_engine::{Engine, Event};

use super::asked::{Asked, Lapse, Outcome};

pub(in crate::web) type Listing = Arc<Vec<Directory>>;

/// What a peer says of themselves beside their share list.
#[derive(Clone)]
pub(in crate::web) struct Info {
    pub(in crate::web) description: String,
    pub(in crate::web) uploads: u32,
    pub(in crate::web) queue: u32,
    pub(in crate::web) free: bool,
}

/// A peer's whole share list and what they say of themselves.
pub(in crate::web) type Shares = (Listing, Option<Info>);

/// How long a peer is given to send their profile.
const INFO_WAIT: Duration = Duration::from_secs(20);
/// How long the server is given to say whether a user is online.
const STATUS_WAIT: Duration = Duration::from_secs(5);
/// The largest peer picture kept and shown. Ordinary avatars are far
/// smaller; this bounds what is remembered.
const MAX_PICTURE: usize = 1 << 20;

/// The questions the UI asks about other users, each asked once and its
/// answer remembered (see [`Asked`]).
#[derive(Clone)]
pub(in crate::web) struct Peers {
    /// Share lists: large, slow to send, and a burden on the peer, so kept
    /// ten minutes after they were last looked at, and only the last few.
    pub(in crate::web) shares: Arc<Asked<Shares>>,
    /// What a peer says of themselves: description, picture, slots.
    pub(in crate::web) info: Arc<Asked<Arc<UserInfo>>>,
    /// What the server says of a user: status, shares, speed, interests.
    pub(in crate::web) server: Arc<Asked<Server>>,
    /// Whether a user is online, for search results.
    pub(in crate::web) status: Arc<Asked<&'static str>>,
}

impl Default for Peers {
    fn default() -> Self {
        let minute = Duration::from_secs(60);
        Self {
            shares: Arc::new(Asked::new(Lapse::Unseen, 10 * minute, 2 * minute, 4)),
            info: Arc::new(Asked::new(Lapse::Unseen, 10 * minute, 2 * minute, 16)),
            server: Arc::new(Asked::new(Lapse::Aged, minute, minute, 64)),
            status: Arc::new(Asked::new(Lapse::Aged, 5 * minute, minute, 2000)),
        }
    }
}

impl Peers {
    /// Ask `username` for their share list, with their profile beside it.
    pub(in crate::web) fn ask_shares(&self, engine: &Engine, username: &str) {
        let (engine, user) = (engine.clone(), username.to_string());
        self.shares.ask(username, async move {
            let info = tokio::time::timeout(INFO_WAIT, engine.user_info(&user));
            let (dirs, info) = tokio::join!(engine.browse(&user), info);
            let listing: Listing = Arc::new(dirs.map_err(|e| e.to_string())?);
            let info = info.ok().and_then(Result::ok).map(|i| Info {
                description: i.description,
                uploads: i.total_uploads,
                queue: i.queue_size,
                free: i.slots_free,
            });
            Ok((listing, info))
        });
    }

    /// Ask `username` what they say of themselves.
    pub(in crate::web) fn ask_info(&self, engine: &Engine, username: &str) {
        let (engine, user) = (engine.clone(), username.to_string());
        self.info.ask(username, async move {
            match tokio::time::timeout(INFO_WAIT, engine.user_info(&user)).await {
                Ok(Ok(mut info)) => {
                    info.picture = info.picture.filter(|p| p.len() <= MAX_PICTURE);
                    Ok(Arc::new(info))
                }
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err(format!("no answer in {} seconds", INFO_WAIT.as_secs())),
            }
        });
    }

    /// Ask the server what it knows of `username`.
    pub(in crate::web) fn ask_server(&self, engine: &Engine, username: &str) {
        let (engine, user) = (engine.clone(), username.to_string());
        self.server.ask(
            username,
            async move { Ok(from_server(&engine, &user).await) },
        );
    }

    /// Ask the server whether `username` is online.
    pub(in crate::web) fn ask_status(&self, engine: &Engine, username: &str) {
        let (engine, user) = (engine.clone(), username.to_string());
        self.status
            .ask(username, async move { status(&engine, &user).await });
    }
}

/// Whether `username` is online, as the server answers among every other
/// message it sends.
async fn status(engine: &Engine, username: &str) -> Outcome<&'static str> {
    let mut events = engine.events();
    engine
        .send(ToServer::GetUserStatus {
            username: username.to_string(),
        })
        .map_err(|e| e.to_string())?;
    let wait = async {
        loop {
            match events.recv().await {
                Ok(Event::Server(msg)) => {
                    if let FromServer::UserStatus {
                        username: u,
                        status,
                        ..
                    } = &*msg
                        && u == username
                    {
                        return Ok(status_word(*status));
                    }
                }
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return Err("the connection closed".to_string()),
            }
        }
    };
    tokio::time::timeout(STATUS_WAIT, wait)
        .await
        .unwrap_or_else(|_| Err("no answer".to_string()))
}

/// What the server knows of a user, as far as it answered in time.
#[derive(Default, Clone)]
pub(in crate::web) struct Server {
    pub(in crate::web) status: Option<UserStatus>,
    pub(in crate::web) stats: Option<UserStats>,
    pub(in crate::web) interests: Option<(Vec<String>, Vec<String>)>,
}

/// Ask the server for a user's status, stats and interests. Its answers
/// arrive among every other server message, picked out by name.
async fn from_server(engine: &Engine, username: &str) -> Server {
    let mut events = engine.events();
    let user = || username.to_string();
    for msg in [
        ToServer::GetUserStatus { username: user() },
        ToServer::GetUserStats { username: user() },
        ToServer::UserInterests { username: user() },
    ] {
        if engine.send(msg).is_err() {
            return Server::default();
        }
    }
    let mut out = Server::default();
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        while out.status.is_none() || out.stats.is_none() || out.interests.is_none() {
            match events.recv().await {
                Ok(Event::Server(msg)) => match &*msg {
                    FromServer::UserStatus {
                        username: u,
                        status,
                        ..
                    } if u == username => out.status = Some(*status),
                    FromServer::UserStats { username: u, stats } if u == username => {
                        out.stats = Some(*stats)
                    }
                    FromServer::UserInterests {
                        username: u,
                        likes,
                        hates,
                    } if u == username => out.interests = Some((likes.clone(), hates.clone())),
                    _ => {}
                },
                Ok(Event::Status(_)) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                }
                Err(_) => return,
            }
        }
    })
    .await;
    out
}

pub(in crate::web) fn status_word(s: UserStatus) -> &'static str {
    match s {
        UserStatus::Online => "online",
        UserStatus::Away => "away",
        UserStatus::Offline => "offline",
    }
}
