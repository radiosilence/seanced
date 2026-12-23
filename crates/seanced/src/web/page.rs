//! The pages, one module per tab, named as the nav names them. Each has its
//! address, what it reads for it and when to read it again, as an
//! [`askamastar::Page`], and the actions taken from it.

pub(super) mod activity;
pub(super) mod bans;
pub(super) mod browse;
pub(super) mod chat;
pub(super) mod downloads;
pub(super) mod library;
pub(super) mod profile;
pub(super) mod search;
pub(super) mod settings;
pub(super) mod triage;
pub(super) mod uploads;
pub(super) mod wishlist;

/// A tab in the nav.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Tab {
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
    pub(super) const ALL: &[Tab] = &[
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
    pub(super) fn label(self) -> &'static str {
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

    pub(super) fn href(self) -> &'static str {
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
