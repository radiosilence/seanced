//! Profiles: the description and picture a user shows peers who ask, and
//! what the server says about them.
//!
//! Each peer answers for itself, so seeing someone's profile means
//! connecting to them, which takes a while or fails when they are offline;
//! the server's part (status, shares, speed, interests) arrives first and
//! stands on its own. The last few answers are kept, which is also what
//! their pictures are served from. This account's own profile is kept in
//! the database and set on the engine, which hands it to any peer asking.

use std::time::Duration;

use askamastar::{Address as _, Changes, Live, Page, Part, get, post, view};
use axum::extract::{Multipart, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response, Result};
use koan_kit_web as kit;
use slsk_engine::slsk_proto::peer::UserInfo;
use slsk_engine::slsk_proto::server::{FromServer, ToServer, UserStats, UserStatus};
use slsk_engine::{Engine, Event};

use super::Tab;
use crate::live::{self, Topic};
use crate::web::layout::Frame;
use crate::web::{UiState, accepted, failed};

/// The largest picture accepted for upload, before it is scaled down.
pub(in crate::web) const MAX_UPLOAD: usize = 16 << 20;

#[get("/profile")]
pub(in crate::web) struct Profile {
    /// This account's own when empty.
    username: String,
}

#[view("profile/page.html")]
pub(in crate::web) struct ProfileView {
    frame: Frame,
    username: String,
    card: Option<Live<Card>>,
    /// This account's description and whether it has a picture, for the
    /// form that edits them.
    edit: Option<(String, bool)>,
}

impl ProfileView {
    fn picture_input(&self) -> kit::Input<'static> {
        kit::Input::new(kit::InputKind::File, "picture").attr("accept", "image/jpeg,image/png")
    }
}

impl Page for Profile {
    type Cx = State<UiState>;
    type View = ProfileView;

    async fn load(&self, s: &State<UiState>) -> Result<ProfileView> {
        let username = self.username.trim().to_string();
        let frame = Frame::of(&s.app, Tab::Profile).await?;
        let mut view = ProfileView {
            frame: if username.is_empty() {
                frame
            } else {
                frame.heading(username.clone())
            },
            username,
            card: None,
            edit: None,
        };
        let Some(engine) = s.app.session.engine() else {
            return Ok(view);
        };
        let me = engine.username();
        let user = if view.username.is_empty() {
            me.clone()
        } else {
            view.username.clone()
        };
        if user == me {
            let profile = engine.profile();
            view.edit = Some((profile.description, profile.picture.is_some()));
        }
        view.card = Some(Card::live(user, s).await?);
        Ok(view)
    }

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([Topic::Account, Topic::Profile]))
    }
}

/// Asks a peer and the server again rather than using the answers kept.
#[post("/profile/{username}/refresh")]
pub(in crate::web) struct Refresh {
    username: String,
}

pub(in crate::web) async fn refresh(
    State(s): State<UiState>,
    Refresh { username }: Refresh,
) -> Response {
    s.peers.info.forget(&username);
    s.peers.server.forget(&username);
    accepted()
}

/// `username`'s profile as it stands: this account's own, or a peer's from
/// what they and the server have answered so far.
pub(in crate::web) async fn card(s: &UiState, engine: &Engine, username: &str) -> Card {
    let server = s
        .peers
        .server
        .answer(username)
        .and_then(Result::ok)
        .unwrap_or_default();
    if username == engine.username() {
        return own(s, engine, server).await;
    }
    let banned = engine.is_banned(username);
    let card = match s.peers.info.answer(username) {
        Some(Ok(info)) => peer(username, banned, &server, Some(&info), None, false),
        Some(Err(e)) => peer(
            username,
            banned,
            &server,
            None,
            Some(format!("{username} did not send their profile: {e}")),
            false,
        ),
        None => peer(
            username,
            banned,
            &server,
            None,
            Some(format!("Asking {username} for their profile…")),
            true,
        ),
    };
    Card {
        buddy: s.app.social.is_buddy(username).await,
        ..card
    }
}

/// Who a user is, as they and the server say. Both take seconds to answer, and
/// the card is loaded again as each does.
#[view("profile/card.html")]
pub(in crate::web) struct Card {
    username: String,
    mine: bool,
    banned: bool,
    buddy: bool,
    status: Option<&'static str>,
    picture: Option<String>,
    description: String,
    /// Label and value, in the order shown.
    stats: Vec<(&'static str, String)>,
    likes: Vec<String>,
    hates: Vec<String>,
    /// Why the peer's own part is missing, or that it is on its way.
    note: Option<String>,
    /// The note says the peer's own part is on its way.
    asking: bool,
}

impl Part for Card {
    type Key = String;
    type Cx = UiState;

    fn key(&self) -> String {
        self.username.clone()
    }

    async fn load(username: String, s: &UiState) -> Result<Self> {
        let engine = s.app.session.engine().ok_or(StatusCode::NOT_FOUND)?;
        s.peers.ask_server(engine, &username);
        if username != engine.username() {
            s.peers.ask_info(engine, &username);
        }
        Ok(card(s, engine, &username).await)
    }

    fn changes(username: String, _: &UiState) -> Changes {
        live::follow([
            Topic::Peer(username),
            Topic::Buddies,
            Topic::Bans,
            Topic::Profile,
            Topic::Shares,
        ])
    }
}

impl Card {
    /// Headed by the name and whether they are online, or that they are
    /// banned, with whether they are online beside it.
    fn card(&self) -> kit::Card<'_> {
        let card = kit::Card::new(if self.mine {
            format!("{} (you)", self.username)
        } else {
            self.username.clone()
        });
        match (self.banned, self.status) {
            (true, online) => card.trailing(online).status(kit::Status::bad("banned")),
            (false, Some(online)) => card.status(crate::web::state(online, online)),
            (false, None) => card,
        }
    }

    fn pairs(&self) -> kit::Pairs<'_> {
        self.stats
            .iter()
            .map(|(label, value)| (*label, value))
            .collect()
    }

    fn browse_label(&self) -> &'static str {
        if self.mine {
            "Browse your shares"
        } else {
            "Browse shares"
        }
    }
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
pub(in crate::web) async fn from_server(engine: &Engine, username: &str) -> Server {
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

pub(super) fn status_word(s: UserStatus) -> &'static str {
    match s {
        UserStatus::Online => "online",
        UserStatus::Away => "away",
        UserStatus::Offline => "offline",
    }
}

/// A profile picture: this account's own, or a peer's from their last answer.
#[get("/profile/picture")]
pub(in crate::web) struct Picture {
    username: String,
    /// Changes with the picture, so a cached copy of an old one is never shown.
    v: String,
}

fn picture_href(username: &str, bytes: &[u8]) -> String {
    Picture::at()
        .username(username)
        .v(crate::web::fingerprint(bytes))
        .to_string()
}

fn shared(stats: &UserStats) -> String {
    format!("{} files in {} folders", stats.files, stats.dirs)
}

pub(in crate::web) fn peer(
    username: &str,
    banned: bool,
    server: &Server,
    info: Option<&UserInfo>,
    note: Option<String>,
    asking: bool,
) -> Card {
    let mut stats = Vec::new();
    if let Some(st) = &server.stats {
        stats.push(("Shares", shared(st)));
        stats.push(("Average speed", kit::rate(u64::from(st.avg_speed))));
    }
    match (info, &server.stats) {
        (Some(i), _) => {
            stats.push(("Uploads", i.total_uploads.to_string()));
            stats.push(("Queue", i.queue_size.to_string()));
            stats.push((
                "Upload slot",
                if i.slots_free { "free" } else { "none free" }.into(),
            ));
        }
        (None, Some(st)) => stats.push(("Uploads", st.upload_num.to_string())),
        (None, None) => {}
    }
    let (likes, hates) = server.interests.clone().unwrap_or_default();
    Card {
        username: username.to_string(),
        mine: false,
        banned,
        buddy: false,
        status: server.status.map(status_word),
        picture: info
            .and_then(|i| i.picture.as_deref())
            .filter(|p| crate::art::mime_of(p).is_some())
            .map(|p| picture_href(username, p)),
        description: info.map(|i| i.description.clone()).unwrap_or_default(),
        stats,
        likes,
        hates,
        note,
        asking,
    }
}

/// This account's profile, as peers see it, with what it has shared and
/// fetched. The totals are kept in the database, so they span restarts.
pub(in crate::web) async fn own(s: &UiState, engine: &Engine, server: Server) -> Card {
    let me = engine.username();
    let profile = engine.profile();
    let db = &s.app.db;
    let (totals, served) = tokio::join!(crate::db::totals(db), crate::db::served_user_counts(db));
    let totals = totals.unwrap_or_default();
    let total = |name: &str| {
        totals
            .iter()
            .find(|(n, _)| n == name)
            .map_or(0, |(_, v)| *v)
    };
    let (folders, files) = engine.share_counts();
    let mut stats = vec![("Shares", format!("{files} files in {folders} folders"))];
    if let Some(st) = &server.stats {
        stats.push(("Average upload speed", kit::rate(u64::from(st.avg_speed))));
    }
    stats.extend([
        (
            "Uploaded",
            format!(
                "{} in {} files",
                kit::size(total("uploaded_bytes").max(0) as u64),
                total("uploads_completed")
            ),
        ),
        (
            "Users served",
            served.map(|(_, _, ever)| ever).unwrap_or(0).to_string(),
        ),
        (
            "Downloaded",
            kit::size(total("downloaded_bytes").max(0) as u64),
        ),
    ]);
    let (likes, hates) = server.interests.unwrap_or_default();
    Card {
        picture: profile.picture.as_deref().map(|p| picture_href(&me, p)),
        username: me,
        mine: true,
        banned: false,
        buddy: false,
        status: server.status.map(status_word),
        description: profile.description,
        stats,
        likes,
        hates,
        note: None,
        asking: false,
    }
}

/// Save this account's description and picture. The picture is kept as it
/// was unless a new one is uploaded or `clear` is ticked.
pub(in crate::web) async fn save(State(s): State<UiState>, mut multipart: Multipart) -> Response {
    let Some(engine) = s.app.session.engine().cloned() else {
        return failed(&anyhow::anyhow!("Sign in to Soulseek first."));
    };
    let mut description = None;
    let mut upload = Vec::new();
    let mut clear = false;
    let read: anyhow::Result<()> = async {
        while let Some(field) = multipart.next_field().await? {
            match field.name().unwrap_or_default() {
                "description" => description = Some(field.text().await?),
                "picture" => upload = field.bytes().await?.to_vec(),
                "clear" => clear = !field.text().await?.is_empty(),
                _ => {}
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = read {
        return failed(&e);
    }
    let current = engine.profile();
    let picture = if !upload.is_empty() {
        match tokio::task::spawn_blocking(move || crate::art::avatar(&upload)).await {
            Ok(Ok(p)) => Some(p.into()),
            Ok(Err(e)) => return failed(&e),
            Err(e) => return failed(&e.into()),
        }
    } else if clear {
        None
    } else {
        current.picture
    };
    let profile = slsk_engine::Profile {
        description: description
            .map(|d| d.replace("\r\n", "\n").trim().to_string())
            .unwrap_or(current.description),
        picture,
    };
    if let Err(e) = crate::db::save_profile(
        &s.app.db,
        &engine.username(),
        &profile.description,
        profile.picture.as_deref(),
    )
    .await
    {
        return failed(&e.into());
    }
    engine.set_profile(profile);
    live::changed([Topic::Profile]);
    askama_datastar::events([kit::Flash::ok("Profile saved.").patch().into()])
}

pub(in crate::web) async fn picture(
    State(s): State<UiState>,
    Picture { username, .. }: Picture,
) -> Response {
    let bytes = match s.app.session.engine() {
        Some(e) if e.username() == username => e.profile().picture.map(|p| p.to_vec()),
        _ => s
            .peers
            .info
            .answer(&username)
            .and_then(Result::ok)
            .and_then(|i| i.picture.as_ref().map(|p| p.to_vec())),
    };
    match bytes {
        Some(b) => crate::web::page::library::image_response(b, true),
        None => http::StatusCode::NOT_FOUND.into_response(),
    }
}
