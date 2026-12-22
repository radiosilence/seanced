//! What every page shares: the status line, the nav with its badges, and the
//! live stream that keeps both current.

use std::time::Duration;

use askama::Template;
use askama_datastar::Html;
use askamastar::{Back, Changes, post};
use axum::extract::State;
use axum::response::{IntoResponse as _, Response};
use futures_util::{StreamExt as _, stream};
use koan_kit_web as kit;

use super::page::Tab;
use super::page::downloads::Downloads;
use super::{APP_CSS, Draw, ICON_32, ICON_192, TOUCH_ICON, UiState, accepted, failed};
use crate::App;
use crate::live::Topic;

/// The document every page is drawn in, around the page's own body.
#[derive(Template)]
#[template(path = "layout.html")]
pub(super) struct Layout {
    pub(super) title: Html,
    pub(super) status: Html,
    pub(super) nav: Html,
    /// The address of the page's live stream.
    pub(super) stream: &'static str,
    /// The page's starting signals.
    pub(super) signals: String,
    pub(super) main: Html,
}

impl Layout {
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn css(&self) -> String {
        APP_CSS.url("/assets/app.css")
    }
    fn icons(&self) -> [String; 3] {
        icons()
    }
    /// The page's live stream, opened again whenever it ends or goes quiet, and afresh when a signal it answers for
    /// changes: `_drawn` among them, since a page loaded in place at the address it already shows has a new body the
    /// stream has drawn nothing into.
    fn stream(&self) -> Html {
        askama_datastar::reopen_on(self.stream, &["url", "librows", "_drawn"])
    }
}

fn icons() -> [String; 3] {
    [
        ICON_32.url("/assets/icon-32.png"),
        ICON_192.url("/assets/icon-192.png"),
        TOUCH_ICON.url("/assets/apple-touch-icon.png"),
    ]
}

/// What every page on askamastar has around it, drawn by `frame.html`, which their templates extend.
pub(super) struct Frame {
    status: Status,
    nav: Nav,
    /// What the page shows, for its title, where the tab's name does not say.
    heading: Option<String>,
}

impl Frame {
    pub(super) async fn of(app: &App, tab: Tab) -> Self {
        Self {
            status: Status::of(app),
            nav: Nav::of(app, tab).await,
            heading: None,
        }
    }

    pub(super) fn heading(mut self, heading: String) -> Self {
        self.heading = Some(heading);
        self
    }

    pub(super) fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    pub(super) fn css(&self) -> String {
        APP_CSS.url("/assets/app.css")
    }
    pub(super) fn icons(&self) -> [String; 3] {
        icons()
    }
    pub(super) fn title(&self) -> Html {
        Title::of(self.nav.tab, self.heading.as_deref()).draw()
    }
    pub(super) fn status(&self) -> Html {
        self.status.draw()
    }
    pub(super) fn nav(&self) -> Html {
        self.nav.draw()
    }
}

/// When a page showing `topics` may have changed: as one of them does, or as what the status line and nav show does.
pub(super) fn changes(s: &UiState, topics: &'static [Topic]) -> Changes {
    let counts = crate::live::subscribe();
    let seen = *counts.borrow();
    let live = stream::unfold((counts, seen), move |(mut counts, mut seen)| async move {
        loop {
            counts.changed().await.ok()?;
            let now = *counts.borrow_and_update();
            let moved = |t: &Topic| now[*t as usize] != seen[*t as usize];
            let shown = moved(&Topic::Social) || topics.iter().any(moved);
            seen = now;
            if shown {
                return Some(((), (counts, seen)));
            }
        }
    });
    // The hour's search budget rolls along with no event.
    let minute = stream::unfold((), |()| async {
        let into = chrono::Utc::now().timestamp().rem_euclid(60).unsigned_abs();
        tokio::time::sleep(Duration::from_secs(60 - into)).await;
        Some(((), ()))
    });
    let mut all = vec![
        live.boxed(),
        minute.boxed(),
        askamastar::watch(slsk_engine::changes()),
    ];
    all.extend(
        s.app
            .session
            .engine()
            .map(|e| askamastar::watch(e.status())),
    );
    stream::select_all(all).boxed()
}

/// The document's title: what the page shows, then the app.
#[derive(Template)]
#[template(path = "layout/title.html")]
pub(super) struct Title<'a> {
    name: &'a str,
}

impl<'a> Title<'a> {
    /// The page's heading when it has one, else its tab's name.
    pub(super) fn of(tab: Tab, heading: Option<&'a str>) -> Self {
        Self {
            name: heading.unwrap_or(tab.label()),
        }
    }
}

/// The page's own region, which a link or form loading in place replaces whole.
#[derive(Template)]
#[template(path = "layout/main.html")]
pub(super) struct Main {
    pub(super) body: Html,
}

/// The tabs, the one shown marked, with the badges of those that have one.
#[derive(Template)]
#[template(path = "layout/nav.html")]
pub(super) struct Nav {
    tab: Tab,
    /// Files being sent or waiting to be.
    uploads: usize,
    /// Private messages not yet read.
    unread: i64,
}

impl Nav {
    pub(super) async fn of(app: &App, tab: Tab) -> Self {
        Self::new(app, tab, app.social.unread().await.unwrap_or(0))
    }

    /// The nav with `unread` private messages, as last read.
    pub(super) fn new(app: &App, tab: Tab, unread: i64) -> Self {
        Self {
            tab,
            uploads: app.session.engine().map_or(0, |e| e.uploads_pending()),
            unread,
        }
    }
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

#[derive(Template)]
#[template(path = "layout/status.html")]
pub(super) struct Status {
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

impl Status {
    pub(super) fn of(app: &App) -> Self {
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

/// Signs in to Soulseek.
#[post("/account")]
pub(super) struct Account {
    username: String,
    password: String,
}

pub(super) async fn account(
    State(s): State<UiState>,
    back: Back,
    Account { username, password }: Account,
) -> Response {
    let username = username.trim();
    if username.is_empty() || password.is_empty() {
        return failed(&anyhow::anyhow!("Give both the username and the password."));
    }
    match s.app.session.use_account(username, &password).await {
        Ok(_) => {
            let _ = s.app.jobs.resume().await;
            crate::live::changed(Topic::Social);
            back.or(&Downloads::at()).into_response()
        }
        Err(e) => failed(&e),
    }
}

#[post("/reconnect")]
pub(super) struct Reconnect {}

pub(super) async fn reconnect(State(s): State<UiState>, _: Reconnect) -> Response {
    if let Some(e) = s.app.session.engine() {
        e.reconnect();
    }
    accepted()
}
