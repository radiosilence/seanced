//! What can be done to a job. An action changes the job and says nothing more:
//! the open page shows the change, which is the confirmation.

use std::collections::HashSet;

use anyhow::Context as _;
use askamastar::{Back, post, said};
use axum::extract::State;
use axum::response::{IntoResponse as _, Redirect, Response, Result};
use uuid::Uuid;

use super::_reads::{Lazy, Pick};
use crate::jobs::views;
use crate::web::routes::index::Downloads;
use crate::web::{Refused, UiState};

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

pub(in crate::web) async fn act(
    State(s): State<UiState>,
    back: Back,
    Act { id, step }: Act,
) -> Result<Response, Refused> {
    let jobs = &s.app.jobs;
    match step {
        Step::Retry => jobs.retry(id).await?,
        Step::Cancel => jobs.cancel(id).await?,
        Step::Remove => jobs.remove(id).await?,
        Step::Approve => jobs.import_soon(id, true, None).await?,
        Step::Next => jobs.next_source(id, crate::jobs::cause::REQUESTED).await?,
        // Not waited for: filing waits behind any other import. The card
        // shows it importing, then filed, or back in review with the reason
        // it was refused.
        Step::AsIs => jobs.import_as_is_soon(id, sift::Edits::default()).await?,
        Step::Finish => jobs.finish(id).await?,
        Step::Scam => {
            let scam = views::mark_scam(&s.app, id).await?;
            let moved = scam.jobs.iter().filter(|j| j.moved_to.is_some()).count();
            let words = format!(
                "Banned {}; {moved} of {} albums moved to another peer",
                scam.peer,
                scam.jobs.len()
            );
            return Ok((said(words), back).into_response());
        }
    }
    Ok(back.into_response())
}

#[post("/jobs/{id}/resolve/{release}")]
pub(in crate::web) struct Resolve {
    id: Uuid,
    release: String,
}

/// One of the job's candidate releases, applied.
pub(in crate::web) async fn resolve(
    State(s): State<UiState>,
    back: Back,
    Resolve { id, release }: Resolve,
) -> Result<Back, Refused> {
    let release = crate::library::release_id(&release);
    let release = release.context("That is not a release.")?;
    s.app.jobs.import_soon(id, false, Some(release)).await?;
    Ok(back)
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
) -> Result<Redirect, Refused> {
    let jobs = &s.app.jobs;
    let release = jobs.release_from(id, &release).await?;
    jobs.import_soon(id, false, Some(release)).await?;
    Ok(back.or(&Downloads::at()))
}

#[post("/jobs/{id}/pick")]
pub(in crate::web) struct PickFiles {
    id: Uuid,
    /// The files the form showed, and those of them ticked.
    shown: Vec<String>,
    want: Vec<String>,
}

/// The ticked files are fetched and the rest skipped.
pub(in crate::web) async fn pick_files(
    State(s): State<UiState>,
    PickFiles { id, shown, want }: PickFiles,
) -> Response {
    let want: HashSet<String> = want.into_iter().collect();
    // Only the files the form showed: a source changed since it was drawn
    // brings files nobody has chosen about.
    let skip = shown.into_iter().filter(|f| !want.contains(f)).collect();
    let error = s
        .app
        .jobs
        .skip_files(id, &skip, &want)
        .await
        .err()
        .map(|e| format!("{e:#}"));
    Lazy::pick(id).answer(Ok(Pick::of(&s.app, id, error).await))
}
