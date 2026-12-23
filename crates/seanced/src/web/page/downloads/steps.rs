//! What can be done to a job, and starting one from a link. An action changes
//! the job and says nothing more: the open page shows the change, which is the
//! confirmation.

use askamastar::{Address as _, Back, post};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Redirect, Response, Result};
use koan_kit_web as kit;
use uuid::Uuid;

use super::Downloads;
use crate::App;
use crate::jobs::views;
use crate::web::{UiState, accepted, failed};

#[post("/import-url")]
pub(in crate::web) struct ImportUrl {
    url: String,
}

/// A download link, such as a Bandcamp purchase, fetched and imported.
pub(in crate::web) async fn import_url(
    State(s): State<UiState>,
    ImportUrl { url }: ImportUrl,
) -> Result<Redirect, Response> {
    match s.app.jobs.from_url(&url).await {
        Ok(_) => Ok(Downloads::at().redirect()),
        Err(e) => Err(failed(&e)),
    }
}

/// What can be done to a job.
#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(in crate::web) enum Step {
    Retry,
    Cancel,
    Remove,
    Approve,
    Next,
    AsIs,
    Finish,
    Scam,
}

#[post("/jobs/{id}/{step}")]
pub(in crate::web) struct Act {
    id: Uuid,
    step: Step,
}

pub(in crate::web) async fn act(State(s): State<UiState>, Act { id, step }: Act) -> Response {
    let jobs = &s.app.jobs;
    let result = match step {
        Step::Retry => jobs.retry(id).await,
        Step::Cancel => jobs.cancel(id).await,
        Step::Remove => jobs.remove(id).await,
        Step::Approve => jobs.import_soon(id, true, None).await,
        Step::Next => jobs.next_source(id, crate::jobs::cause::REQUESTED).await,
        // Not waited for: filing waits behind any other import. The card
        // shows it importing, then filed, or back in review with the reason
        // it was refused.
        Step::AsIs => jobs.import_as_is_soon(id, sift::Edits::default()).await,
        Step::Finish => jobs.finish(id).await,
        Step::Scam => return scam(&s.app, id).await,
    };
    match result {
        Ok(()) => accepted(),
        Err(e) => failed(&e),
    }
}

async fn scam(app: &App, id: Uuid) -> Response {
    match views::mark_scam(app, id).await {
        Ok(scam) => {
            let moved = scam.jobs.iter().filter(|j| j.moved_to.is_some()).count();
            let msg = format!(
                "Banned {}; {moved} of {} albums moved to another peer",
                scam.peer,
                scam.jobs.len()
            );
            askama_datastar::events([
                kit::Flash::ok(&msg).patch().into(),
                kit::Confirm::close().into(),
            ])
        }
        Err(e) => failed(&e),
    }
}

#[post("/jobs/{id}/resolve/{release}")]
pub(in crate::web) struct Resolve {
    id: Uuid,
    release: String,
}

/// One of the job's candidate releases, applied.
pub(in crate::web) async fn resolve(
    State(s): State<UiState>,
    Resolve { id, release }: Resolve,
) -> Response {
    let Some(release) = crate::library::release_id(&release) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match s.app.jobs.import_soon(id, false, Some(release)).await {
        Ok(()) => accepted(),
        Err(e) => failed(&e),
    }
}

#[post("/jobs/{id}/release")]
pub(in crate::web) struct UseRelease {
    id: Uuid,
    release: String,
}

/// A release named by hand, for when MusicBrainz or Discogs has it but the
/// matcher did not offer it. Takes the bare id or a pasted release link.
pub(in crate::web) async fn use_release(
    State(s): State<UiState>,
    back: Back,
    UseRelease { id, release }: UseRelease,
) -> Result<Redirect, Response> {
    let jobs = &s.app.jobs;
    let applied = async {
        let release = jobs.release_from(id, &release).await?;
        jobs.import_soon(id, false, Some(release)).await
    };
    match applied.await {
        Ok(()) => Ok(back.or(&Downloads::at())),
        Err(e) => Err(failed(&e)),
    }
}
