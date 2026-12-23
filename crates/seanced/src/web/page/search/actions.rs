//! What can be done to a search, and to a folder it found.

use askamastar::{Address as _, Back, post};
use axum::extract::State;
use axum::response::{IntoResponse as _, Response};
use koan_kit_web as kit;
use uuid::Uuid;

use super::results::{Found, folder_id};
use super::{Search, run};
use crate::db;
use crate::search;
use crate::web::page::browse::confirm_download;
use crate::web::{UiState, accepted, failed};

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
