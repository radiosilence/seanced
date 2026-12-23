//! What can be done to a search, and to a folder it found.

use askamastar::{Address as _, Back, post, said};
use axum::extract::State;
use axum::response::{IntoResponse as _, Redirect, Response};
use uuid::Uuid;

use super::results::{Found, folder_id};
use super::{Search, run};
use crate::db;
use crate::search;
use crate::web::page::browse::downloads::confirm_download;
use crate::web::{Refused, UiState};

#[post("/search/tabs/{id}/pin")]
pub(in crate::web) struct Pin {
    id: Uuid,
}

/// Pins the tab, or unpins it.
pub(in crate::web) async fn pin(
    State(s): State<UiState>,
    back: Back,
    Pin { id }: Pin,
) -> Result<Back, Refused> {
    if let Some(tab) = db::search_tab(&s.app.db, id).await? {
        db::pin_search_tab(&s.app.db, id, !tab.pinned).await?;
    }
    Ok(back)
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
) -> Result<Redirect, Refused> {
    let tabs = db::search_tabs(&s.app.db).await.unwrap_or_default();
    db::close_search_tabs(&s.app.db, Some(id)).await?;
    if back.at::<Search>().is_none_or(|at| at.tab != Some(id)) {
        return Ok(back.or(&Search::at()));
    }
    let i = tabs.iter().position(|t| t.id == id);
    let neighbour = i.and_then(|i| tabs.get(i + 1).or(tabs.get(i.checked_sub(1)?)));
    Ok(Search::at().tab(neighbour.map(|t| t.id)).redirect())
}

#[post("/search/close-unpinned")]
pub(in crate::web) struct CloseUnpinned {}

pub(in crate::web) async fn close_unpinned(
    State(s): State<UiState>,
    back: Back,
    _: CloseUnpinned,
) -> Result<Redirect, Refused> {
    db::close_search_tabs(&s.app.db, None).await?;
    let open = db::search_tabs(&s.app.db).await.unwrap_or_default();
    let shown = back.at::<Search>().and_then(|at| at.tab);
    if shown.is_none_or(|id| open.iter().any(|t| t.id == id)) {
        return Ok(back.or(&Search::at()));
    }
    Ok(Search::at().tab(open.first().map(|t| t.id)).redirect())
}

#[post("/search/tabs/{id}/again")]
pub(in crate::web) struct Again {
    id: Uuid,
}

pub(in crate::web) async fn again(
    State(s): State<UiState>,
    back: Back,
    Again { id }: Again,
) -> Result<Back, Refused> {
    let tab = db::search_tab(&s.app.db, id).await?;
    let tab = tab.ok_or_else(|| Refused::because("That search is closed."))?;
    db::rerun_search_tab(&s.app.db, id).await?;
    search::forget_answers(&tab.query);
    run(&s, id, tab.query, tab.lossless);
    Ok(back)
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
    back: Back,
    Download {
        id,
        folder,
        confirmed,
    }: Download,
) -> Result<Response, Refused> {
    let tab = db::search_tab(&s.app.db, id).await?;
    let tab = tab.ok_or_else(|| Refused::because("That search is closed."))?;
    let folders = Found::by(&s, &tab).await?.folders;
    let folder = folders.into_iter().find(|f| folder_id(f) == folder);
    let folder =
        folder.ok_or_else(|| Refused::because("The search no longer finds that folder."))?;
    let jobs = &s.app.jobs;
    let files = jobs.folder_files(&folder).await?;
    let action = Download::at(id, folder_id(&folder));
    let sizes = files.iter().map(|f| f.1);
    if let Some(asked) = confirm_download(&action, Vec::new(), confirmed, sizes) {
        return Ok(asked);
    }
    jobs.queue_folder(&folder, Some(tab.query), Vec::new(), &files)
        .await?;
    let name = crate::web::folder_heading(&folder.path).unwrap_or(folder.path);
    let words = format!("Downloading {name} from {}", folder.username);
    Ok((said(words), back).into_response())
}
