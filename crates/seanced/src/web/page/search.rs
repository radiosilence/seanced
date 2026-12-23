//! The Search tab. Each search the page is given opens a tab of its own,
//! kept in the database with the best of what it found, so several searches
//! can be read one at a time and survive a restart. A search runs in a task
//! of its own and keeps its results when it finishes, whether or not a page
//! is watching: the page shows what it has heard while it runs and what it
//! kept after. Results older than the network's ten-minute reuse are marked
//! stale and can be searched again.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use askamastar::{Address as _, Back, Changes, Page, get, post, view};
use axum::extract::State;
use axum::response::{IntoResponse as _, Response, Result};
use koan_kit_web as kit;
use slsk_engine::slsk_proto::RawStr;
use slsk_engine::slsk_proto::peer::SearchResponse;
use uuid::Uuid;

use super::Tab;
use super::browse::confirm_download;
use crate::db::{self, SearchTab};
use crate::folders::{Filter, Folder};
use crate::live::{self, Topic};
use crate::search;
use crate::web::layout::Frame;
use crate::web::{UiState, accepted, failed, unread};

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

/// What a tab's search has found: as it was kept, or as far as peers have
/// answered. Folders are best first, and none from a banned peer.
struct Found {
    folders: Vec<Folder>,
    responses: usize,
    /// Folders found, of which the best [`KEEP`] are kept.
    found: usize,
    error: Option<String>,
    finished: Option<chrono::DateTime<chrono::Utc>>,
    searching: bool,
}

impl Found {
    async fn by(s: &UiState, tab: &SearchTab) -> anyhow::Result<Self> {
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

/// The folders a tab found, the first `shown` of them.
struct Results {
    tab: Uuid,
    query: String,
    stale: bool,
    /// What it found, with the folders beyond those shown left out.
    found: Found,
    /// How many were.
    more: usize,
    /// Whether the peers behind the folders are online, as far as the
    /// server has said.
    statuses: HashMap<String, &'static str>,
}

impl Results {
    async fn of(s: &UiState, tab: &SearchTab, shown: usize) -> anyhow::Result<Self> {
        let mut found = Found::by(s, tab).await?;
        let shown = shown.clamp(1, KEEP);
        let more = found.folders.len().saturating_sub(shown);
        found.folders.truncate(shown);
        let mut results = Self {
            tab: tab.id,
            query: tab.query.clone(),
            stale: stale(tab),
            found,
            more,
            statuses: HashMap::new(),
        };
        results.statuses = results
            .users()
            .into_iter()
            .filter_map(|u| Some((u.to_string(), s.peers.status.answer(u)?.ok()?)))
            .collect();
        Ok(results)
    }

    /// The peers behind the folders shown.
    fn users(&self) -> HashSet<&str> {
        let folders = self.found.folders.iter();
        folders.map(|f| f.username.as_str()).collect()
    }

    /// A folder's card: what it is called, and whether its peer can send it
    /// now. A lossless one is marked along its edge.
    fn card(&self, f: &Folder) -> kit::Card<'static> {
        let path = f.remote_path.to_string_lossy();
        let card =
            kit::Card::new(crate::web::folder_heading(&path).unwrap_or_else(|| f.username.clone()))
                .id(format!("r-{}", folder_id(f)))
                .status(if f.free_slot {
                    kit::Status::ok("free slot")
                } else {
                    kit::Status::wait(format!("queue {}", f.queue_length))
                });
        if f.lossless {
            card.class("border-l-2 border-l-brand")
        } else {
            card
        }
    }

    fn status(&self, f: &Folder) -> Option<&'static str> {
        self.statuses.get(&f.username).copied()
    }

    fn crumbs(&self, f: &Folder) -> Vec<super::browse::Child> {
        super::browse::crumbs(f.remote_path.as_bytes())
    }
    fn id(&self, f: &Folder) -> u64 {
        folder_id(f)
    }
    /// A folder of the path to `f`, in its peer's shares.
    fn folder(&self, f: &Folder, at: &super::browse::Child) -> String {
        let at = super::browse::Key(at.path.clone());
        super::browse::Browse::at()
            .username(&f.username)
            .key(at)
            .to_string()
    }
    /// A file's path below the result's folder, which keeps a disc
    /// subfolder's name when discs are grouped into one result.
    fn within(&self, f: &Folder, file: &crate::folders::File) -> String {
        let full = file.remote.as_bytes();
        let rest = full
            .strip_prefix(f.remote_path.as_bytes())
            .and_then(|r| r.strip_prefix(b"\\"))
            .unwrap_or(full);
        RawStr(rest.to_vec().into())
            .to_string_lossy()
            .replace('\\', "/")
    }
    fn size(&self, b: &u64) -> String {
        kit::size(*b)
    }
    fn quality(&self, f: &Folder) -> String {
        match (f.lossless, f.bit_depth, f.sample_rate, f.bitrate) {
            (true, Some(d), Some(r), _) => format!("{d}/{}", r as f64 / 1000.0),
            (true, ..) => "lossless".into(),
            (false, _, _, Some(b)) => format!("{b} kbps"),
            _ => "lossy".into(),
        }
    }
}

/// What names a folder in the page and to its download: stable while a search
/// regroups what it has heard, so an open list of files stays with its folder.
fn folder_id(f: &Folder) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    (&f.username, f.remote_path.as_bytes()).hash(&mut h);
    h.finish()
}

#[post("/search/tabs/{id}/pin")]
pub(in crate::web) struct Pin {
    id: Uuid,
}

/// Pins the tab, or unpins it.
pub(in crate::web) async fn pin(State(s): State<UiState>, Pin { id }: Pin) -> Response {
    let pinned = match db::search_tab(&s.app.db, id).await {
        Ok(Some(t)) => !t.pinned,
        Ok(None) => return accepted(),
        Err(e) => return failed(&e.into()),
    };
    match db::pin_search_tab(&s.app.db, id, pinned).await {
        Ok(()) => accepted(),
        Err(e) => failed(&e.into()),
    }
}

#[post("/search/tabs/{id}/close")]
pub(in crate::web) struct Close {
    id: Uuid,
}

/// Closing the tab the page shows moves to the one after it, or else the
/// one before.
pub(in crate::web) async fn close(
    State(s): State<UiState>,
    back: Back,
    Close { id }: Close,
) -> Response {
    let tabs = db::search_tabs(&s.app.db).await.unwrap_or_default();
    if let Err(e) = db::close_search_tabs(&s.app.db, Some(id)).await {
        return failed(&e.into());
    }
    if back.at::<Search>().is_none_or(|at| at.tab != Some(id)) {
        return accepted();
    }
    let i = tabs.iter().position(|t| t.id == id);
    let neighbour = i.and_then(|i| tabs.get(i + 1).or(tabs.get(i.checked_sub(1)?)));
    Search::at()
        .tab(neighbour.map(|t| t.id))
        .redirect()
        .into_response()
}

#[post("/search/close-unpinned")]
pub(in crate::web) struct CloseUnpinned {}

/// Asked first, in the page's question, which closes once it is done.
pub(in crate::web) async fn close_unpinned(
    State(s): State<UiState>,
    back: Back,
    _: CloseUnpinned,
) -> Response {
    if let Err(e) = db::close_search_tabs(&s.app.db, None).await {
        return failed(&e.into());
    }
    let open = db::search_tabs(&s.app.db).await.unwrap_or_default();
    let shown = back.at::<Search>().and_then(|at| at.tab);
    if shown.is_none_or(|id| open.iter().any(|t| t.id == id)) {
        return accepted();
    }
    let to = Search::at().tab(open.first().map(|t| t.id)).to_string();
    askama_datastar::events([
        kit::Confirm::close().into(),
        askama_datastar::go(&to).into(),
    ])
}

#[post("/search/tabs/{id}/again")]
pub(in crate::web) struct Again {
    id: Uuid,
}

pub(in crate::web) async fn again(State(s): State<UiState>, Again { id }: Again) -> Response {
    let tab = match db::search_tab(&s.app.db, id).await {
        Ok(Some(t)) => t,
        Ok(None) => return failed(&anyhow::anyhow!("That search is closed.")),
        Err(e) => return failed(&e.into()),
    };
    if let Err(e) = db::rerun_search_tab(&s.app.db, id).await {
        return failed(&e.into());
    }
    search::forget_answers(&tab.query);
    run(&s, id, tab.query, tab.lossless);
    accepted()
}

/// A folder a tab found, downloaded.
#[post("/search/tabs/{id}/download/{folder}")]
pub(in crate::web) struct Download {
    id: Uuid,
    folder: u64,
    /// What was agreed to, when it is more than goes without asking.
    confirmed: Option<String>,
}

/// The files the search listed come with it, to fetch by name when the peer
/// will not list the folder.
pub(in crate::web) async fn download(
    State(s): State<UiState>,
    Download {
        id,
        folder,
        confirmed,
    }: Download,
) -> Response {
    let found = async {
        let tab = db::search_tab(&s.app.db, id).await?;
        let tab = tab.ok_or_else(|| anyhow::anyhow!("That search is closed."))?;
        let folders = Found::by(&s, &tab).await?.folders;
        let folder = folders.into_iter().find(|f| folder_id(f) == folder);
        let folder =
            folder.ok_or_else(|| anyhow::anyhow!("The search no longer finds that folder."))?;
        let files = s.app.jobs.folder_files(&folder).await?;
        anyhow::Ok((tab, folder, files))
    };
    let (tab, folder, files) = match found.await {
        Ok(found) => found,
        Err(e) => return failed(&e),
    };
    let action = Download::at(id, folder_id(&folder));
    let sizes = files.iter().map(|f| f.1);
    if let Some(asked) = confirm_download(&action, Vec::new(), confirmed, sizes) {
        return asked;
    }
    let queued = &s.app.jobs;
    let queued = queued.queue_folder(&folder, Some(tab.query), Vec::new(), &files);
    match queued.await {
        Ok(_) => {
            let name = crate::web::folder_heading(&folder.path).unwrap_or(folder.path);
            let said = format!("Downloading {name} from {}", folder.username);
            askama_datastar::events([kit::Flash::ok(said).patch().into()])
        }
        Err(e) => failed(&e),
    }
}
