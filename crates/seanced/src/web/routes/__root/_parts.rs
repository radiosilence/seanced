//! The nav with its badges, and the status line. Each is loaded by itself, so no page is for what they show.

use std::sync::Arc;
use std::time::Duration;

use askamastar::{Changes, Part, every, view};
use axum::response::Result;
use koan_kit_web as kit;

use super::_actions::{Account, Reconnect};
use super::Tab;
use crate::App;
use crate::live::{self, Topic};

/// The tabs, the one shown marked, with the badges of those that have one.
#[view("__root/nav.html")]
pub(in crate::web) struct Nav {
    tab: Tab,
    /// Files being sent or waiting to be.
    uploads: usize,
    /// Private messages not yet read.
    unread: i64,
}

impl Part for Nav {
    type Key = Tab;
    type Cx = Arc<App>;

    fn key(&self) -> Tab {
        self.tab
    }

    async fn load(tab: Tab, app: &Arc<App>) -> Result<Self> {
        Ok(Self {
            tab,
            uploads: app.session.engine().map_or(0, |e| e.uploads_pending()),
            unread: app.social.unread().await.unwrap_or(0),
        })
    }

    fn changes(_: Tab, _: &Arc<App>) -> Changes {
        live::follow([Topic::Account, Topic::Uploads, Topic::Messages])
    }
}

impl Nav {
    /// One tab per page, the page shown current.
    fn tabs(&self) -> Vec<kit::Tab<'static>> {
        Tab::ALL
            .iter()
            .map(|t| {
                kit::Tab::new(t.label(), t.href())
                    .current(*t == self.tab)
                    .count(self.badge(t))
            })
            .collect()
    }
    /// A tab's count, empty when it has none.
    fn badge(&self, t: &Tab) -> String {
        let n = match t {
            Tab::Uploads => self.uploads as i64,
            Tab::Chat => self.unread,
            _ => 0,
        };
        if n > 0 { n.to_string() } else { String::new() }
    }
}

/// The account and what the engine is doing, all of it read from the engine's memory.
#[view("__root/status.html")]
pub(in crate::web) struct Status {
    state: &'static str,
    username: Option<String>,
    detail: Option<String>,
    files: usize,
    up: String,
    down: String,
    children: usize,
    /// The distributed network's parent, which passes searches down to us.
    parent: Option<String>,
    /// Searches this hour, and the hourly budget (0 for none).
    searches: (usize, usize),
    /// Once the budget is spent, when the next search is free (ms since the
    /// epoch).
    search_free: Option<i64>,
}

impl Part for Status {
    type Key = ();
    type Cx = Arc<App>;

    fn key(&self) {}

    async fn load((): (), app: &Arc<App>) -> Result<Self> {
        Ok(Self::of(app))
    }

    fn changes((): (), _: &Arc<App>) -> Changes {
        // Searches leave the hour's budget with no event.
        live::follow([Topic::Account, Topic::Shares, Topic::Network])
            .or(every(Duration::from_secs(60)))
    }
}

impl Status {
    fn of(app: &App) -> Self {
        let Some(e) = app.session.engine() else {
            return Self {
                state: "no-account",
                username: None,
                detail: None,
                files: 0,
                up: String::new(),
                down: String::new(),
                children: 0,
                parent: None,
                searches: (0, 0),
                search_free: None,
            };
        };
        use slsk_engine::Status as S;
        let (state, detail) = match &*e.status().borrow() {
            S::Connecting => ("connecting", None),
            S::LoggedIn { .. } => ("connected", None),
            S::Rejected { reason } => ("rejected", Some(reason.clone())),
            S::Displaced => (
                "displaced",
                Some("another client logged in with this account".to_string()),
            ),
            S::Disconnected { error } => ("disconnected", Some(error.clone())),
        };
        let (up, down) = e.speeds();
        let (used, budget, frees) = e.search_budget();
        let (parent, _, _, children) = e.distributed();
        Self {
            state,
            username: Some(e.username()),
            detail,
            files: e.share_counts().1,
            up: kit::rate(up),
            down: kit::rate(down),
            children,
            parent,
            searches: (used, budget),
            search_free: frees
                .filter(|_| budget > 0 && used >= budget)
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64),
        }
    }
}
