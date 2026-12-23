//! The Settings tab: the shares, upload slots and speed limits, interests,
//! and which services matching uses.

use askamastar::{Address as _, Changes, Page, get, post, view};
use axum::extract::State;
use axum::response::{Redirect, Response, Result};
use koan_kit_web as kit;

use super::Tab;
use crate::App;
use crate::live::{self, Topic};
use crate::web::layout::Frame;
use crate::web::{UiState, failed};

#[get("/settings")]
pub(in crate::web) struct Settings;

#[post("/settings/slots")]
pub(in crate::web) struct Slots {
    slots: usize,
}

/// Kilobytes per second; 0 is unlimited.
#[post("/settings/limits")]
pub(in crate::web) struct Limits {
    up: u64,
    down: u64,
}

#[post("/settings/rescan")]
pub(in crate::web) struct Rescan;

#[post("/settings/interest")]
pub(in crate::web) struct Interest {
    item: String,
    liked: bool,
}

#[post("/settings/interest/{item}/forget")]
pub(in crate::web) struct Forget {
    item: String,
}

#[view("settings/page.html")]
pub(in crate::web) struct SettingsView {
    frame: Frame,
    panel: Panel,
}

impl Page for Settings {
    type Cx = State<UiState>;
    type View = SettingsView;

    async fn load(&self, s: &State<UiState>) -> Result<SettingsView> {
        Ok(SettingsView {
            frame: Frame::of(&s.app, Tab::Settings).await?,
            panel: Panel::of(&s.app).await,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([
            Topic::Account,
            Topic::Settings,
            Topic::Interests,
            Topic::Shares,
        ]))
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

/// Back to the page, which shows what was set, or why it was not.
fn settled(result: anyhow::Result<()>) -> Result<Redirect, Response> {
    match result {
        Ok(()) => Ok(Settings::at().redirect()),
        Err(e) => Err(failed(&e)),
    }
}

pub(in crate::web) async fn slots(
    State(s): State<UiState>,
    Slots { slots }: Slots,
) -> Result<Redirect, Response> {
    let engine = s.app.session.require();
    settled(engine.map(|e| e.set_upload_slots(slots.max(1))))
}

pub(in crate::web) async fn limits(
    State(s): State<UiState>,
    Limits { up, down }: Limits,
) -> Result<Redirect, Response> {
    let engine = s.app.session.require();
    settled(engine.map(|e| e.set_limits(up.saturating_mul(1024), down.saturating_mul(1024))))
}

pub(in crate::web) async fn rescan(
    State(s): State<UiState>,
    _: Rescan,
) -> Result<Redirect, Response> {
    settled(s.app.session.require().map(|e| {
        let e = e.clone();
        tokio::spawn(async move { e.rescan().await });
    }))
}

pub(in crate::web) async fn interest(
    State(s): State<UiState>,
    Interest { item, liked }: Interest,
) -> Result<Redirect, Response> {
    let item = item.trim();
    if item.is_empty() {
        return Err(failed(&anyhow::anyhow!("Say what the interest is.")));
    }
    settled(s.app.social.set_interest(item, Some(liked)).await)
}

pub(in crate::web) async fn forget(
    State(s): State<UiState>,
    Forget { item }: Forget,
) -> Result<Redirect, Response> {
    settled(s.app.social.set_interest(&item, None).await)
}
