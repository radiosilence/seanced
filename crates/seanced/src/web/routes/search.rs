//! The Search tab. Each search the page is given opens a tab of its own,
//! kept in the database with the best of what it found, so several searches
//! can be read one at a time and survive a restart. The page shows what a
//! search has heard while it runs and what it kept after. Results older than
//! the network's ten-minute reuse are marked stale and can be searched again.

use askamastar::{Address as _, Changes, Live, Page, Part as _, RouterExt as _, get, view};
use axum::Router;
use axum::extract::State;
use axum::response::Result;
use koan_kit_web as kit;
use uuid::Uuid;

use super::__root::{Frame, Tab};
use crate::db::{self, SearchTab};
use crate::live::{self, Topic};
use crate::web::state::searches::{open, stale};
use crate::web::{UiState, read};

mod _actions;
mod _parts;

use _actions::{Close, CloseUnpinned, Pin};
use _parts::{Results, Shown};

pub(in crate::web) fn router() -> Router<UiState> {
    Router::new()
        .page::<Search>()
        .handle(_actions::download)
        .handle(_actions::pin)
        .handle(_actions::close)
        .handle(_actions::again)
        .handle(_actions::close_unpinned)
}

/// Folders shown at first, and added by each "Show more". A generic query is
/// answered with thousands, and a page drawing them all every second stops
/// responding.
const FOUND: usize = 100;

#[get("/search")]
pub(in crate::web) struct Search {
    /// What to search for, one search a line: each opens a tab, and the page
    /// moves to the first.
    q: Vec<String>,
    /// Any value means lossless.
    lossless: String,
    /// The tab shown.
    tab: Option<Uuid>,
    /// How many of its folders are.
    #[default(FOUND)]
    shown: usize,
}

#[view("search/page.html")]
pub(in crate::web) struct SearchView {
    frame: Frame,
    at: Search,
    /// The words the shown tab searched for, to edit and search again, which opens a new tab.
    q: String,
    lossless: bool,
    /// Searches were sent, every one of them empty.
    blank: bool,
    tabs: Vec<SearchTab>,
    /// The tab's results, as kept or as heard so far.
    results: Option<Live<Results>>,
}

impl Page for Search {
    type Cx = State<UiState>;
    type View = SearchView;

    async fn load(&self, s: &State<UiState>) -> Result<SearchView> {
        // A search typed or pasted opens its tabs, and the page moves to the first.
        if self.q.iter().any(|q| !q.trim().is_empty()) {
            let typed = self.q.join("\n");
            let first = read(open(s, &typed, !self.lossless.is_empty())).await?;
            return Err(Self::at().tab(first).redirect().into());
        }
        let tabs = read(db::search_tabs(&s.app.db)).await?;
        let tab = tabs.iter().find(|t| Some(t.id) == self.tab);
        // A search has nothing to show until it can be sent.
        let sent = |t: &&SearchTab| t.searched_at.is_some() || s.app.session.engine().is_some();
        let results = match tab.filter(sent) {
            Some(t) => Some(Results::live(Shown::of(t, self.shown), s).await?),
            None => None,
        };
        let frame = Frame::of(&s.app, Tab::Search).await?;
        Ok(SearchView {
            frame: frame.heading(tab.map(|t| t.query.clone())),
            at: self.clone(),
            q: tab.map_or_else(String::new, |t| t.query.clone()),
            lossless: tab.is_none_or(|t| t.lossless),
            blank: !self.q.is_empty(),
            results,
            tabs,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Changes {
        live::follow([Topic::Account, Topic::Searches])
    }
}

/// How long ago, as text for a tab's title, an attribute that cannot hold a [`kit::Time`].
fn title_ago(at: chrono::DateTime<chrono::Utc>) -> String {
    let mins = (chrono::Utc::now() - at).num_minutes().max(0);
    match mins {
        0 => "just now".to_string(),
        1..60 => format!("{mins} min ago"),
        60..1440 => format!("{} h ago", mins / 60),
        _ => format!("{} days ago", mins / 1440),
    }
}

impl SearchView {
    /// A search's tab, with what can be done to it.
    fn tab(&self, t: &SearchTab) -> kit::Tab<'static> {
        // Still searching: the tab's ensō turns. A failed search is never still searching.
        let searching = t.searched_at.is_none() && t.error.is_none();
        // How many folders a search that finished without failing found.
        let found = match (t.searched_at, &t.error) {
            (Some(_), None) => t.found.to_string(),
            _ => String::new(),
        };
        let close = Close::at(t.id).to_string();
        let tab = kit::Tab::new(t.query.clone(), Search::at().tab(Some(t.id)).to_string())
            .current(self.at.tab == Some(t.id))
            .tone(t.error.is_some().then_some(kit::Tone::Bad))
            .busy(searching)
            .count(found)
            .class("compact min-w-0 max-w-full [&>a]:max-w-[18em] [&>a]:min-w-0 [&>a]:truncate")
            .attr("title", about(t))
            // A middle click closes it, asked for once as the kit's buttons are.
            .data("close", close.clone())
            .datastar(
                "on:auxclick",
                "evt.button == 1 && (evt.preventDefault(), @post(el.dataset.close, {retryMaxCount: 0}))",
            )
            .action(
                kit::Button::quiet(format!(
                    "{} {}",
                    if t.pinned { "Unpin" } else { "Pin" },
                    t.query
                ))
                .icon_only(kit::icon::PIN)
                .toggles(kit::icon::PIN_FILLED, t.pinned)
                .post(Pin::at(t.id))
                .busy_key(t.id.to_string()),
            )
            .action(
                kit::Button::quiet(format!("Close {}", t.query))
                    .icon_only(kit::icon::CLOSE)
                    .post(close)
                    .busy_key(t.id.to_string()),
            );
        if t.error.is_none() && stale(t) {
            tab.italic()
        } else {
            tab
        }
    }

    fn unpinned(&self) -> usize {
        self.tabs.iter().filter(|t| !t.pinned).count()
    }
}

/// A tab's title.
fn about(t: &SearchTab) -> String {
    let quality = if t.lossless {
        "lossless"
    } else {
        "any quality"
    };
    match (t.searched_at, &t.error) {
        (None, _) => format!("{} · {quality} · searching", t.query),
        (Some(_), Some(e)) => format!("{} · {quality} · {e}", t.query),
        (Some(at), None) => format!(
            "{} · {quality} · {} folders, searched {}",
            t.query,
            t.found,
            title_ago(at)
        ),
    }
}
