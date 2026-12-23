//! What every page shares: the document, and in it the status line and the nav
//! with its badges, which are parts, so no page is loaded for what they show.

use std::sync::Arc;
use std::time::Duration;

use askama::Template;
use askama_datastar::Html;
use askamastar::{Back, Changes, Live, Part, every, post, view};
use axum::extract::State;
use axum::response::{IntoResponse as _, Response, Result};
use koan_kit_web as kit;

use super::page::Tab;
use super::page::downloads::Downloads;
use super::{APP_CSS, Draw, ICON_32, ICON_192, TOUCH_ICON, UiState, accepted, failed};
use crate::App;
use crate::live::{self, Topic};

fn release(version: &'static str) -> kit::Release<'static> {
    const REPOSITORY: &str = "https://github.com/radiosilence/seanced";
    let release = kit::Release::new("séanced", version, REPOSITORY);
    match version.split_once('+') {
        Some((_, commit)) => release.notes(format!("{REPOSITORY}/commit/{commit}")),
        None => release,
    }
}

fn icons() -> [String; 3] {
    [
        ICON_32.url("/assets/icon-32.png"),
        ICON_192.url("/assets/icon-192.png"),
        TOUCH_ICON.url("/assets/apple-touch-icon.png"),
    ]
}

/// What every page has around it, drawn by `frame.html`, which their templates extend.
pub(super) struct Frame {
    status: Live<Status>,
    nav: Live<Nav>,
    tab: Tab,
    /// What the page shows, for its title, where the tab's name does not say.
    heading: Option<String>,
}

impl Frame {
    pub(super) async fn of(app: &Arc<App>, tab: Tab) -> Result<Self> {
        Ok(Self {
            status: Status::live((), app).await?,
            nav: Nav::live(tab, app).await?,
            tab,
            heading: None,
        })
    }

    pub(super) fn heading(mut self, heading: String) -> Self {
        self.heading = Some(heading);
        self
    }

    /// The build this is, leading to its release's notes, or to its commit when
    /// it is of main and has none.
    pub(super) fn release(&self) -> kit::Release<'static> {
        release(crate::VERSION)
    }
    pub(super) fn css(&self) -> String {
        APP_CSS.url("/assets/app.css")
    }
    pub(super) fn icons(&self) -> [String; 3] {
        icons()
    }
    pub(super) fn title(&self) -> Html {
        Title::of(self.tab, self.heading.as_deref()).draw()
    }
    pub(super) fn status(&self) -> &Live<Status> {
        &self.status
    }
    pub(super) fn nav(&self) -> &Live<Nav> {
        &self.nav
    }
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

/// The tabs, the one shown marked, with the badges of those that have one.
#[view("layout/nav.html")]
pub(super) struct Nav {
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
#[view("layout/status.html")]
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

#[cfg(test)]
mod tests {
    use super::release;

    #[test]
    fn a_build_of_main_leads_to_its_commit_and_a_release_to_its_notes() {
        let main = release("0.47.1-main.412+62e0987").to_string();
        assert!(main.contains("/seanced/commit/62e0987\""), "{main}");
        assert!(main.contains("0.47.1-main.412+62e0987</a>"), "{main}");
        let tagged = release("0.47.0").to_string();
        assert!(tagged.contains("/releases/tag/v0.47.0\""), "{tagged}");
    }
}
