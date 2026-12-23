//! The Bans tab: who gets nothing from us, banned by name or by a pattern
//! their name matches.

use askama_datastar::PatchSignals;
use askamastar::{Address as _, Changes, Page, get, post, view};
use axum::extract::State;
use axum::response::{Redirect, Response, Result};
use koan_kit_web as kit;

use super::Tab;
use crate::App;
use crate::live::{self, Topic};
use crate::social::bans::{BanPattern, set_ban, set_ban_pattern};
use crate::web::layout::Frame;
use crate::web::{UiState, failed};

#[get("/bans")]
pub(in crate::web) struct Bans;

#[post("/bans/add")]
pub(in crate::web) struct Ban {
    username: String,
}

#[post("/bans/remove")]
pub(in crate::web) struct Unban {
    username: String,
}

#[post("/bans/patterns/add")]
pub(in crate::web) struct BanMatching {
    pattern: String,
}

#[post("/bans/patterns/remove")]
pub(in crate::web) struct UnbanMatching {
    pattern: String,
}

#[view("bans/page.html")]
pub(in crate::web) struct BansView {
    frame: Frame,
    list: List,
}

impl Page for Bans {
    type Cx = State<UiState>;
    type View = BansView;

    async fn load(&self, s: &State<UiState>) -> Result<BansView> {
        Ok(BansView {
            frame: Frame::of(&s.app, Tab::Bans).await?,
            list: List::of(&s.app).await,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([Topic::Account, Topic::Bans]))
    }
}

struct List {
    bans: Vec<String>,
    patterns: Vec<BanPattern>,
    error: Option<String>,
}

impl List {
    async fn of(app: &App) -> Self {
        let result = async {
            let engine = app.session.require()?;
            let bans = crate::db::bans(&app.db, &engine.username()).await?;
            anyhow::Ok((bans, crate::social::bans::ban_patterns(app).await?))
        }
        .await;
        match result {
            Ok((bans, patterns)) => Self {
                bans,
                patterns,
                error: None,
            },
            Err(e) => Self {
                bans: Vec::new(),
                patterns: Vec::new(),
                error: Some(format!("{e:#}")),
            },
        }
    }
}

/// The name typed on the page, posted once the page's question is answered.
pub(in crate::web) async fn ban(State(s): State<UiState>, Ban { username }: Ban) -> Response {
    let user = username.trim();
    if user.is_empty() {
        return failed(&anyhow::anyhow!("Say who."));
    }
    match set_ban(&s.app, user, true).await {
        Ok(_) => askama_datastar::events([
            PatchSignals::new(r#"{"_banuser": ""}"#).into(),
            kit::Confirm::close().into(),
        ]),
        Err(e) => failed(&e),
    }
}

/// Back to the page, which shows who is banned now, or why it could not be done.
fn settled(result: anyhow::Result<bool>) -> Result<Redirect, Response> {
    match result {
        Ok(_) => Ok(Bans::at().redirect()),
        Err(e) => Err(failed(&e)),
    }
}

pub(in crate::web) async fn unban(
    State(s): State<UiState>,
    Unban { username }: Unban,
) -> Result<Redirect, Response> {
    settled(set_ban(&s.app, &username, false).await)
}

pub(in crate::web) async fn ban_matching(
    State(s): State<UiState>,
    BanMatching { pattern }: BanMatching,
) -> Result<Redirect, Response> {
    settled(set_ban_pattern(&s.app, &pattern, true).await)
}

pub(in crate::web) async fn unban_matching(
    State(s): State<UiState>,
    UnbanMatching { pattern }: UnbanMatching,
) -> Result<Redirect, Response> {
    settled(set_ban_pattern(&s.app, &pattern, false).await)
}
