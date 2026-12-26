//! What every page has around it: the document, and in it the status line and
//! the nav.

use askama::Template;
use askama_datastar::Html;
use askamastar::{Live, Part as _};
use axum::response::Result;
use koan_kit_web as kit;

use crate::web::{APP_CSS, Draw, ICON_32, ICON_192, PUSH_JS, TOUCH_ICON, UiState, Visitor};

use super::_notices::{Bell, News, WAITING, Waiting};
use super::_parts::{Nav, Status};

/// What a page is loaded from.
pub type Context = UiState;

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

/// What `push.js` subscribes with, and the browser that the server takes this for: it says so again to a sign-in that is new.
pub struct Push {
    pub(in crate::web) key: String,
    pub(in crate::web) browser: String,
}

/// What every page has around it, drawn by `__root/frame.html`, which their templates extend.
pub struct Frame {
    status: Live<Status>,
    nav: Live<Nav>,
    bell: Live<Bell>,
    waiting: Live<Waiting>,
    news: Live<News>,
    push: Option<Push>,
    tab: Tab,
    /// What the page shows, for its title, where the tab's name does not say.
    heading: Option<String>,
}

impl Frame {
    pub async fn of(s: &Visitor, tab: Tab) -> Result<Self> {
        let (app, notices) = (&s.app, &s.notices);
        Ok(Self {
            status: Status::live((), app).await?,
            nav: Nav::live(tab, app).await?,
            bell: Bell::live((), notices).await?,
            waiting: Waiting::live((), notices).await?,
            news: News::live(s.browser.clone(), notices).await?,
            push: notices.public_key().await.map(|key| Push {
                key,
                browser: s.browser.to_string(),
            }),
            tab,
            heading: None,
        })
    }

    pub fn heading(self, heading: Option<String>) -> Self {
        Self { heading, ..self }
    }

    /// The build this is, leading to its release's notes, or to its commit when
    /// it is of main and has none.
    pub fn release(&self) -> kit::Release<'static> {
        release(crate::VERSION)
    }
    pub fn css(&self) -> String {
        APP_CSS.url("/assets/app.css")
    }
    pub fn icons(&self) -> [String; 3] {
        icons()
    }
    pub fn title(&self) -> Html {
        Title::of(self.tab, self.heading.as_deref()).draw()
    }
    pub fn status(&self) -> &Live<Status> {
        &self.status
    }
    pub fn nav(&self) -> &Live<Nav> {
        &self.nav
    }
    pub fn bell(&self) -> &Live<Bell> {
        &self.bell
    }
    pub fn drawer(&self) -> kit::Drawer<'static> {
        kit::Drawer::new(WAITING, "Notifications").close("Close")
    }
    pub fn waiting(&self) -> &Live<Waiting> {
        &self.waiting
    }
    pub fn news(&self) -> &Live<News> {
        &self.news
    }
    pub fn push(&self) -> Option<&Push> {
        self.push.as_ref()
    }
    pub fn push_script(&self) -> String {
        PUSH_JS.url("/assets/push.js")
    }
}

/// The document's title: what the page shows, then the app.
#[derive(Template)]
#[template(path = "__root/title.html")]
pub struct Title<'a> {
    name: &'a str,
}

impl<'a> Title<'a> {
    /// The page's heading when it has one, else its tab's name.
    pub fn of(tab: Tab, heading: Option<&'a str>) -> Self {
        Self {
            name: heading.unwrap_or(tab.label()),
        }
    }
}

/// A tab in the nav.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Tab {
    Search,
    Downloads,
    Uploads,
    Activity,
    Wishlist,
    Library,
    Browse,
    Chat,
    Profile,
    Bans,
    Settings,
    Triage,
}

impl Tab {
    /// In the order the nav lists them.
    pub const ALL: &[Tab] = &[
        Tab::Search,
        Tab::Downloads,
        Tab::Uploads,
        Tab::Activity,
        Tab::Wishlist,
        Tab::Library,
        Tab::Browse,
        Tab::Chat,
        Tab::Profile,
        Tab::Bans,
        Tab::Settings,
        Tab::Triage,
    ];

    /// What the nav calls it.
    pub fn label(self) -> &'static str {
        match self {
            Tab::Search => "search",
            Tab::Downloads => "downloads",
            Tab::Uploads => "uploads",
            Tab::Activity => "activity",
            Tab::Wishlist => "wishlist",
            Tab::Library => "library",
            Tab::Browse => "browse",
            Tab::Chat => "chat",
            Tab::Profile => "profile",
            Tab::Bans => "bans",
            Tab::Settings => "settings",
            Tab::Triage => "triage",
        }
    }

    pub fn href(self) -> &'static str {
        match self {
            Tab::Downloads => "/",
            Tab::Search => "/search",
            Tab::Uploads => "/uploads",
            Tab::Activity => "/activity",
            Tab::Wishlist => "/wishlist",
            Tab::Library => "/library",
            Tab::Browse => "/browse",
            Tab::Chat => "/chat",
            Tab::Profile => "/profile",
            Tab::Bans => "/bans",
            Tab::Settings => "/settings",
            Tab::Triage => "/triage",
        }
    }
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
