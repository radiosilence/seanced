//! The Search tab. Each search the page is given opens a tab of its own,
//! kept in the database with the best of what it found, so several searches
//! can be read one at a time and survive a restart. A search runs in a task
//! of its own and keeps its results when it finishes, whether or not a page
//! is watching: the page shows what it has heard while it runs and what it
//! kept after. Results older than the network's ten-minute reuse are marked
//! stale and can be searched again.

use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

use askamastar::{Address as _, Changes, Page, get, view};
use axum::extract::State;
use axum::response::Result;
use koan_kit_web as kit;
use uuid::Uuid;

use super::Tab;
use crate::db::{self, SearchTab};
use crate::live::{self, Topic};
use crate::search;
use crate::web::layout::Frame;
use crate::web::{Draw as _, UiState, unread};

pub(in crate::web) mod actions;
mod results;

use actions::{Close, CloseUnpinned, Pin};
use results::{Results, best};

/// Folders shown at first, and added by each "Show more". A generic query is
/// answered with thousands, and a page drawing them all every second stops
/// responding.
const FOUND: usize = 100;

/// The most folders a tab keeps, best first.
const KEEP: usize = 500;

/// How long the web UI's searches listen for peers: as long as a grab, so
/// either stands in for the other.
pub(in crate::web) const LISTEN: u64 = 10;

/// Results older than this are stale: the network's reuse of the same words
/// has lapsed, so searching again asks the peers afresh.
const STALE: Duration = Duration::from_secs(600);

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
    results: Option<Results>,
}

impl Page for Search {
    type Cx = State<UiState>;
    type View = SearchView;

    async fn load(&self, s: &State<UiState>) -> Result<SearchView> {
        // A search typed or pasted opens its tabs, and the page moves to the first.
        if self.q.iter().any(|q| !q.trim().is_empty()) {
            let first = open(s, &self.q.join("\n"), !self.lossless.is_empty()).await;
            return Err(Self::at().tab(first.map_err(unread)?).redirect().into());
        }
        let tabs = db::search_tabs(&s.app.db).await.map_err(unread)?;
        let tab = tabs.iter().find(|t| Some(t.id) == self.tab);
        let engine = s.app.session.engine();
        let results = match (tab, engine) {
            (Some(t), _) if t.searched_at.is_some() => {
                let results = Results::of(s, t, self.shown).await.map_err(unread)?;
                // Kept results can be hours old: who is online is asked anew.
                for user in results.users().into_iter().filter(|_| engine.is_some()) {
                    s.peers.ask_status(engine.expect("signed in"), user);
                }
                Some(results)
            }
            // A search lost to a restart starts again here; one running is joined.
            (Some(t), Some(_)) => {
                run(s, t.id, t.query.clone(), t.lossless);
                Some(Results::of(s, t, self.shown).await.map_err(unread)?)
            }
            _ => None,
        };
        let frame = Frame::of(&s.app, Tab::Search).await?;
        Ok(SearchView {
            frame: match tab {
                Some(t) => frame.heading(t.query.clone()),
                None => frame,
            },
            at: self.clone(),
            q: tab.map_or_else(String::new, |t| t.query.clone()),
            lossless: tab.is_none_or(|t| t.lossless),
            blank: !self.q.is_empty(),
            results,
            tabs,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([
            Topic::Account,
            Topic::Searches,
            Topic::Peers,
            Topic::Bans,
        ]))
    }
}

/// Open a tab for each line of `text`, or bring back the one already open for
/// those words and filter, searching it again if it is stale or failed.
/// Returns the first.
async fn open(s: &UiState, text: &str, lossless: bool) -> anyhow::Result<Option<Uuid>> {
    let app = &s.app;
    let mut first = None;
    let mut seen = HashSet::new();
    for words in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if !seen.insert(words.to_lowercase()) {
            continue;
        }
        let id = match db::find_search_tab(&app.db, words, lossless).await? {
            Some(tab) => {
                if tab.error.is_some() || stale(&tab) {
                    db::rerun_search_tab(&app.db, tab.id).await?;
                    run(s, tab.id, tab.query, lossless);
                }
                tab.id
            }
            None => {
                let id = db::open_search_tab(&app.db, words, lossless).await?;
                run(s, id, words.to_string(), lossless);
                id
            }
        };
        first.get_or_insert(id);
    }
    Ok(first)
}

fn stale(tab: &SearchTab) -> bool {
    tab.searched_at
        .is_some_and(|at| (chrono::Utc::now() - at).to_std().is_ok_and(|d| d > STALE))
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

/// Search for the tab in the background and keep what it finds, then ask
/// whether the peers behind the best of it are online. A tab already
/// searching is left to the search it has.
fn run(s: &UiState, id: Uuid, query: String, lossless: bool) {
    static RUNNING: LazyLock<parking_lot::Mutex<HashSet<Uuid>>> = LazyLock::new(Default::default);
    if !RUNNING.lock().insert(id) {
        return;
    }
    let (app, peers) = (s.app.clone(), s.peers.clone());
    tokio::spawn(async move {
        // It may have finished between the page reading the tab and asking for this.
        let tab = db::search_tab(&app.db, id).await;
        if !matches!(tab, Ok(Some(t)) if t.searched_at.is_none()) {
            RUNNING.lock().remove(&id);
            return;
        }
        let heard = match app.session.engine().cloned() {
            Some(engine) => search::responses(&engine, &query, LISTEN)
                .await
                .map_err(|e| format!("{e:#}")),
            None => Err("Sign in to Soulseek first.".to_string()),
        };
        let (responses, found, folders, error) = match heard {
            Ok(responses) => {
                let mut folders = best(&responses, &query, lossless);
                let found = folders.len();
                folders.truncate(KEEP);
                (responses.len(), found, folders, None)
            }
            Err(e) => (0, 0, Vec::new(), Some(e)),
        };
        if let Some(engine) = app.session.engine() {
            let users: HashSet<&str> = folders
                .iter()
                .take(FOUND)
                .map(|f| f.username.as_str())
                .collect();
            for user in users {
                peers.ask_status(engine, user);
            }
        }
        if let Err(e) = db::finish_search_tab(&app.db, id, responses, found, folders, error).await {
            tracing::warn!(%id, error = %e, "could not keep a search's results");
        }
        RUNNING.lock().remove(&id);
    });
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
            // A middle click closes it.
            .data("close", close.clone())
            .datastar(
                "on:auxclick",
                "evt.button == 1 && (evt.preventDefault(), @post(el.dataset.close))",
            )
            .action(
                kit::Button::quiet(format!(
                    "{} {}",
                    if t.pinned { "Unpin" } else { "Pin" },
                    t.query
                ))
                .icon_only(kit::icon::PIN)
                .toggles(kit::icon::PIN_FILLED, t.pinned)
                .post(Pin::at(t.id).to_string())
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
