//! Who a user is, as they and the server say. Both take seconds to answer, and the card is loaded again as each does.

use askamastar::{Changes, Part, view};
use axum::http::StatusCode;
use axum::response::Result;
use koan_kit_web as kit;
use slsk_engine::Engine;
use slsk_engine::slsk_proto::peer::UserInfo;
use slsk_engine::slsk_proto::server::UserStats;

use super::_actions::Refresh;
use super::_reads::picture_href;
use crate::live::{self, Topic};
use crate::web::UiState;
use crate::web::state::peers::{Server, status_word};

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
            (false, Some(online)) => card.status(crate::web::status(online, online)),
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
