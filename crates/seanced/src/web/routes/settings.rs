//! The Settings tab: the shares, upload slots and speed limits, interests,
//! and which services matching uses.

use askamastar::{Address as _, Changes, Page, get, post, view};
use axum::extract::State;
use axum::response::{Redirect, Result};
use koan_kit_web as kit;

use super::_push::{Kinds, Stop, Test};
use crate::App;
use crate::db::{self, PushTo};
use crate::live::{self, Topic};
use crate::web::routes::__root::{Frame, Tab};
use crate::web::state::notices::Kind;
use crate::web::{Refused, UiState, Visitor, filled, read};

#[get("/settings")]
pub struct Settings;

#[post("/settings/slots")]
pub struct Slots {
    slots: usize,
}

/// Kilobytes per second; 0 is unlimited.
#[post("/settings/limits")]
pub struct Limits {
    up: u64,
    down: u64,
}

#[post("/settings/rescan")]
pub struct Rescan;

#[post("/settings/interest")]
pub struct Interest {
    item: String,
    liked: bool,
}

#[post("/settings/interest/{item}/forget")]
pub struct Forget {
    item: String,
}

#[view("settings/page.html")]
pub struct SettingsView {
    frame: Frame,
    panel: Panel,
    push: Option<PushTo>,
    /// The other browsers that are sent notifications: each one's id, its name and since when.
    others: Vec<(i64, String, chrono::DateTime<chrono::Utc>)>,
}

impl SettingsView {
    fn ago(&self, at: &chrono::DateTime<chrono::Utc>) -> kit::Time<'static> {
        crate::web::ago(*at)
    }

    /// Whether this browser is sent `kind`.
    fn sent(&self, kind: &Kind) -> bool {
        let push = self.push.iter().flat_map(|push| &push.without);
        push.into_iter().all(|name| name != kind.name())
    }
}

impl Page for Settings {
    type Cx = Visitor;
    type View = SettingsView;

    async fn load(&self, s: &Visitor) -> Result<SettingsView> {
        Ok(SettingsView {
            frame: Frame::of(s, Tab::Settings).await?,
            panel: Panel::of(&s.app).await,
            push: read(db::push_to(&s.app.db, s.browser.0.to_vec())).await?,
            others: read(db::push_to_others(&s.app.db, s.browser.0.to_vec())).await?,
        })
    }

    fn changes(&self, _: &Visitor) -> Changes {
        live::follow([
            Topic::Account,
            Topic::Settings,
            Topic::Interests,
            Topic::Shares,
            Topic::Push,
        ])
    }
}

struct Panel {
    limits: std::sync::Arc<crate::config::Config>,
    connected: bool,
    slots: usize,
    /// Kilobytes per second; 0 is unlimited.
    up_kb: u64,
    down_kb: u64,
    folders: usize,
    files: usize,
    interests: Vec<(String, bool)>,
    discogs: bool,
    acoustid: bool,
}

impl Panel {
    async fn of(app: &App) -> Self {
        let mut view = Self {
            limits: app.cfg.clone(),
            connected: false,
            slots: 0,
            up_kb: 0,
            down_kb: 0,
            folders: 0,
            files: 0,
            interests: Vec::new(),
            discogs: app.jobs.discogs(),
            acoustid: app.jobs.acoustid(),
        };
        if let Some(e) = app.session.engine() {
            let (up, down) = e.limits();
            (view.folders, view.files) = e.share_counts();
            view.connected = true;
            view.slots = e.upload_slots();
            view.up_kb = up / 1024;
            view.down_kb = down / 1024;
            view.interests = app.social.interests().await.unwrap_or_default();
        }
        view
    }

    fn rate(&self, kb: &u64) -> String {
        if *kb == 0 {
            "unlimited".into()
        } else {
            kit::rate(kb * 1024)
        }
    }
}

pub async fn slots(State(s): State<UiState>, Slots { slots }: Slots) -> Result<Redirect, Refused> {
    s.app.session.require()?.set_upload_slots(slots.max(1));
    Ok(Settings::at().redirect())
}

pub async fn limits(
    State(s): State<UiState>,
    Limits { up, down }: Limits,
) -> Result<Redirect, Refused> {
    let engine = s.app.session.require()?;
    engine.set_limits(up.saturating_mul(1024), down.saturating_mul(1024));
    Ok(Settings::at().redirect())
}

pub async fn rescan(State(s): State<UiState>, _: Rescan) -> Result<Redirect, Refused> {
    let engine = s.app.session.require()?.clone();
    tokio::spawn(async move { engine.rescan().await });
    Ok(Settings::at().redirect())
}

pub async fn interest(
    State(s): State<UiState>,
    Interest { item, liked }: Interest,
) -> Result<Redirect, Refused> {
    let item = filled(&item, "Say what the interest is.")?;
    s.app.social.set_interest(item, Some(liked)).await?;
    Ok(Settings::at().redirect())
}

pub async fn forget(
    State(s): State<UiState>,
    Forget { item }: Forget,
) -> Result<Redirect, Refused> {
    s.app.social.set_interest(&item, None).await?;
    Ok(Settings::at().redirect())
}
