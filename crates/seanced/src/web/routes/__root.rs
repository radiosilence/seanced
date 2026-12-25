//! What every page has around it: the document, and in it the status line and
//! the nav.

use std::sync::Arc;

use askama::Template;
use askama_datastar::Html;
use askamastar::{Live, Part as _, RouterExt as _};
use axum::Router;
use axum::response::Result;
use koan_kit_web as kit;

use crate::App;
use crate::web::{APP_CSS, Draw, ICON_32, ICON_192, TOUCH_ICON, UiState};

mod _actions;
pub(in crate::web) mod _confirm;
mod _parts;

use _parts::{Nav, Status};

pub(in crate::web) fn router() -> Router<UiState> {
    Router::new()
        .handle(_actions::account)
        .handle(_actions::reconnect)
}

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

/// What every page has around it, drawn by `__root/frame.html`, which their templates extend.
pub(in crate::web) struct Frame {
    status: Live<Status>,
    nav: Live<Nav>,
    tab: Tab,
    /// What the page shows, for its title, where the tab's name does not say.
    heading: Option<String>,
}

impl Frame {
    pub(in crate::web) async fn of(app: &Arc<App>, tab: Tab) -> Result<Self> {
        Ok(Self {
            status: Status::live((), app).await?,
            nav: Nav::live(tab, app).await?,
            tab,
            heading: None,
        })
    }

    pub(in crate::web) fn heading(self, heading: Option<String>) -> Self {
        Self { heading, ..self }
    }

    /// The build this is, leading to its release's notes, or to its commit when
    /// it is of main and has none.
    pub(in crate::web) fn release(&self) -> kit::Release<'static> {
        release(crate::VERSION)
    }
    pub(in crate::web) fn css(&self) -> String {
        APP_CSS.url("/assets/app.css")
    }
    pub(in crate::web) fn icons(&self) -> [String; 3] {
        icons()
    }
    pub(in crate::web) fn title(&self) -> Html {
        Title::of(self.tab, self.heading.as_deref()).draw()
    }
    pub(in crate::web) fn status(&self) -> &Live<Status> {
        &self.status
    }
    pub(in crate::web) fn nav(&self) -> &Live<Nav> {
        &self.nav
    }
}

/// The document's title: what the page shows, then the app.
#[derive(Template)]
#[template(path = "__root/title.html")]
pub(in crate::web) struct Title<'a> {
    name: &'a str,
}

impl<'a> Title<'a> {
    /// The page's heading when it has one, else its tab's name.
    pub(in crate::web) fn of(tab: Tab, heading: Option<&'a str>) -> Self {
        Self {
            name: heading.unwrap_or(tab.label()),
        }
    }
}

/// A tab in the nav.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(in crate::web) enum Tab {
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
    pub(in crate::web) const ALL: &[Tab] = &[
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
    pub(in crate::web) fn label(self) -> &'static str {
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

    pub(in crate::web) fn href(self) -> &'static str {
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
