//! The searches that the Search page's tabs are of. Each runs in a task of its
//! own and keeps its results when it finishes, whether or not a page is
//! watching.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use slsk_engine::slsk_proto::peer::SearchResponse;
use uuid::Uuid;

use super::UiState;
use crate::db::{self, SearchTab};
use crate::folders::{Filter, Folder};
use crate::search;

/// The most folders a tab keeps, best first.
pub(in crate::web) const KEEP: usize = 500;

/// How long the web UI's searches listen for peers: as long as a grab, so
/// either stands in for the other.
pub(in crate::web) const LISTEN: u64 = 10;

/// Results older than this are stale: the network's reuse of the same words
/// has lapsed, so searching again asks the peers afresh.
const STALE: Duration = Duration::from_secs(600);

/// Open a tab for each line of `text`, or bring back the one already open for
/// those words and filter, searching it again if it is stale or failed.
/// Returns the first.
pub(in crate::web) async fn open(
    s: &UiState,
    text: &str,
    lossless: bool,
) -> anyhow::Result<Option<Uuid>> {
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

pub(in crate::web) fn stale(tab: &SearchTab) -> bool {
    tab.searched_at
        .is_some_and(|at| (chrono::Utc::now() - at).to_std().is_ok_and(|d| d > STALE))
}

/// Search for the tab in the background and keep what it finds. A tab
/// already searching is left to the search it has.
pub(in crate::web) fn run(s: &UiState, id: Uuid, query: String, lossless: bool) {
    static RUNNING: LazyLock<parking_lot::Mutex<HashSet<Uuid>>> = LazyLock::new(Default::default);
    if !RUNNING.lock().insert(id) {
        return;
    }
    let app = s.app.clone();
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
        if let Err(e) = db::finish_search_tab(&app.db, id, responses, found, folders, error).await {
            tracing::warn!(%id, error = %e, "could not keep a search's results");
        }
        RUNNING.lock().remove(&id);
    });
}

/// The answers as albums, best first.
fn best(responses: &[Arc<SearchResponse>], query: &str, lossless: bool) -> Vec<Folder> {
    let filter = Filter {
        lossless,
        ..Default::default()
    };
    crate::folders::relevant(
        crate::folders::group(responses.iter().map(Arc::as_ref), &filter),
        query,
    )
}

/// What a tab's search has found: as it was kept, or as far as peers have
/// answered. Folders are best first, and none from a banned peer.
pub(in crate::web) struct Found {
    pub(in crate::web) folders: Vec<Folder>,
    pub(in crate::web) responses: usize,
    /// Folders found, of which the best [`KEEP`] are kept.
    pub(in crate::web) found: usize,
    pub(in crate::web) error: Option<String>,
    pub(in crate::web) finished: Option<chrono::DateTime<chrono::Utc>>,
    pub(in crate::web) searching: bool,
}

impl Found {
    pub(in crate::web) async fn by(s: &UiState, tab: &SearchTab) -> anyhow::Result<Self> {
        let engine = s.app.session.engine();
        if tab.searched_at.is_some() {
            let mut folders = db::search_tab_folders(&s.app.db, tab.id).await?;
            folders.retain(|f| engine.is_none_or(|e| !e.is_banned(&f.username)));
            return Ok(Self {
                folders,
                responses: tab.responses as usize,
                found: tab.found as usize,
                error: tab.error.clone(),
                finished: tab.searched_at,
                searching: false,
            });
        }
        let heard = search::heard(&tab.query).unwrap_or_default();
        let responses =
            engine.map_or_else(Default::default, |e| search::unbanned(e, &heard.responses));
        let mut folders = best(&responses, &tab.query, tab.lossless);
        let found = folders.len();
        folders.truncate(KEEP);
        Ok(Self {
            folders,
            responses: responses.len(),
            found,
            error: heard.error.as_ref().map(|e| e.to_string()),
            finished: heard.finished,
            searching: !heard.done,
        })
    }
}
