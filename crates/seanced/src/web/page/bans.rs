//! The Bans tab: who gets nothing from us, banned by name or by a pattern
//! their name matches.

use askamastar::{Address as _, Changes, Page, get, post, view};
use axum::extract::State;
use axum::response::{Redirect, Result};
use koan_kit_web as kit;

use super::Tab;
use crate::App;
use crate::live::{self, Topic};
use crate::social::bans::{BanPattern, set_ban, set_ban_pattern};
use crate::web::layout::Frame;
use crate::web::{Refused, UiState};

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

pub(in crate::web) async fn ban(
    State(s): State<UiState>,
    Ban { username }: Ban,
) -> Result<Redirect, Refused> {
    let user = username.trim();
    if user.is_empty() {
        return Err(Refused::because("Say who."));
    }
    set_ban(&s.app, user, true).await?;
    Ok(Bans::at().redirect())
}

pub(in crate::web) async fn unban(
    State(s): State<UiState>,
    Unban { username }: Unban,
) -> Result<Redirect, Refused> {
    set_ban(&s.app, &username, false).await?;
    Ok(Bans::at().redirect())
}

pub(in crate::web) async fn ban_matching(
    State(s): State<UiState>,
    BanMatching { pattern }: BanMatching,
) -> Result<Redirect, Refused> {
    set_ban_pattern(&s.app, &pattern, true).await?;
    Ok(Bans::at().redirect())
}

pub(in crate::web) async fn unban_matching(
    State(s): State<UiState>,
    UnbanMatching { pattern }: UnbanMatching,
) -> Result<Redirect, Refused> {
    set_ban_pattern(&s.app, &pattern, false).await?;
    Ok(Bans::at().redirect())
}
