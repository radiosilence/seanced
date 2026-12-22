//! What the UI asks of peers and the server about them, and the Ban button
//! every page naming a peer shows: search results, uploads, profiles, shares
//! and job cards.

use std::sync::Arc;
use std::time::Duration;

use askamastar::post;
use axum::extract::State;
use axum::response::Response;
use koan_kit_web as kit;
use slsk_engine::slsk_proto::peer::UserInfo;
use slsk_engine::slsk_proto::server::{FromServer, ToServer, UserStatus};
use slsk_engine::{Engine, Event};

use super::asked::{Asked, Lapse, Outcome};
use super::page::browse::{Info, Listing};
use super::page::profile::Server;
use super::{UiState, failed};

/// A peer's whole share list and what they say of themselves.
pub(super) type Shares = (Listing, Option<Info>);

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
pub(super) struct Peers {
    /// Share lists: large, slow to send, and a burden on the peer, so kept
    /// ten minutes after they were last looked at, and only the last few.
    pub(super) shares: Arc<Asked<Shares>>,
    /// What a peer says of themselves: description, picture, slots.
    pub(super) info: Arc<Asked<Arc<UserInfo>>>,
    /// What the server says of a user: status, shares, speed, interests.
    pub(super) server: Arc<Asked<Server>>,
    /// Whether a user is online, for search results.
    pub(super) status: Arc<Asked<&'static str>>,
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
    pub(super) fn ask_shares(&self, engine: &Engine, username: &str) {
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
    pub(super) fn ask_info(&self, engine: &Engine, username: &str) {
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
    pub(super) fn ask_server(&self, engine: &Engine, username: &str) {
        let (engine, user) = (engine.clone(), username.to_string());
        self.server.ask(username, async move {
            Ok(super::page::profile::from_server(&engine, &user).await)
        });
    }

    /// Ask the server whether `username` is online.
    pub(super) fn ask_status(&self, engine: &Engine, username: &str) {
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
                        return Ok(match status {
                            UserStatus::Online => "online",
                            UserStatus::Away => "away",
                            UserStatus::Offline => "offline",
                        });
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

/// Bans a peer, or no longer does.
#[post("/peers/{username}/banned/{banned}")]
pub(super) struct SetBan {
    username: String,
    banned: bool,
}

/// A Ban button for a peer, or Unban once banned. Banning asks first: it
/// refuses the peer everything and stops them being downloaded from.
pub(super) fn ban_button(username: &str, banned: bool) -> kit::Button<'static> {
    let button = if banned {
        kit::Button::quiet("Unban")
    } else {
        kit::Button::quiet("Ban")
            .bad()
            .confirm("Ban this user?", "Ban")
            .detail("They get nothing more from you, and nothing is downloaded from them.")
    };
    button.post(SetBan::at(username, !banned).to_string())
}

pub(super) async fn set_ban(
    State(s): State<UiState>,
    SetBan { username, banned }: SetBan,
) -> Response {
    if let Err(e) = crate::social::bans::set_ban(&s.app, &username, banned).await {
        return failed(&e);
    }
    if !banned
        && let Some(pattern) = s
            .app
            .session
            .engine()
            .and_then(|e| e.ban_pattern_for(&username))
    {
        return failed(&anyhow::anyhow!(
            "{username} is still banned by the pattern {pattern}; remove it on the Bans page"
        ));
    }
    let said = if banned {
        format!("Banned {username}")
    } else {
        format!("Unbanned {username}")
    };
    askama_datastar::events([
        kit::Flash::ok(&said).patch().into(),
        kit::Confirm::close().into(),
    ])
}
