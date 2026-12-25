//! The Bans tab: who gets nothing from us, banned by name or by a pattern
//! their name matches.

use askamastar::{Address as _, Changes, Page, get, post, view};
use axum::extract::State;
use axum::response::{Redirect, Result};
use koan_kit_web as kit;

use crate::App;
use crate::live::{self, Topic};
use crate::social::bans::{BanPattern, set_ban, set_ban_pattern};
use crate::web::routes::__root::{Frame, Tab};
use crate::web::{Refused, UiState, filled};

#[get("/bans")]
pub struct Bans;

#[post("/bans/add")]
pub struct Ban {
    username: String,
}

#[post("/bans/remove")]
pub struct Unban {
    username: String,
}

#[post("/bans/patterns/add")]
pub struct BanMatching {
    pattern: String,
}

#[post("/bans/patterns/remove")]
pub struct UnbanMatching {
    pattern: String,
}

#[view("bans/page.html")]
pub struct BansView {
    frame: Frame,
    list: anyhow::Result<List>,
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

    fn changes(&self, _: &State<UiState>) -> Changes {
        live::follow([Topic::Account, Topic::Bans])
    }
}

struct List {
    bans: Vec<String>,
    patterns: Vec<BanPattern>,
}

impl List {
    async fn of(app: &App) -> anyhow::Result<Self> {
        let engine = app.session.require()?;
        Ok(Self {
            bans: crate::db::bans(&app.db, &engine.username()).await?,
            patterns: crate::social::bans::ban_patterns(app).await?,
        })
    }
}

pub async fn ban(State(s): State<UiState>, Ban { username }: Ban) -> Result<Redirect, Refused> {
    let user = filled(&username, "Say who.")?;
    set_ban(&s.app, user, true).await?;
    Ok(Bans::at().redirect())
}

pub async fn unban(
    State(s): State<UiState>,
    Unban { username }: Unban,
) -> Result<Redirect, Refused> {
    set_ban(&s.app, &username, false).await?;
    Ok(Bans::at().redirect())
}

pub async fn ban_matching(
    State(s): State<UiState>,
    BanMatching { pattern }: BanMatching,
) -> Result<Redirect, Refused> {
    set_ban_pattern(&s.app, &pattern, true).await?;
    Ok(Bans::at().redirect())
}

pub async fn unban_matching(
    State(s): State<UiState>,
    UnbanMatching { pattern }: UnbanMatching,
) -> Result<Redirect, Refused> {
    set_ban_pattern(&s.app, &pattern, false).await?;
    Ok(Bans::at().redirect())
}
