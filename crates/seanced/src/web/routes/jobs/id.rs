//! A job's own page, under the Downloads tab: its card while it exists,
//! then where its files come from, what has happened to it, and the log of
//! its import.

use askamastar::{Changes, Live, Page, Part as _, RouterExt as _, get, instead, view};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Result;
use koan_kit_web as kit;
use uuid::Uuid;

use crate::jobs::views::job_view;
use crate::live::{self, Topic};
use crate::web::routes::__root::{Frame, Tab};
use crate::web::{Draw as _, UiState, read};

pub(in crate::web) mod _actions;
pub(in crate::web) mod _parts;
pub(in crate::web) mod _reads;
mod _sources;

use _parts::Card;
use _sources::Sources;

pub(in crate::web) fn router() -> Router<UiState> {
    Router::new()
        .page::<Job>()
        .handle(_reads::sources)
        .handle(_reads::files)
        .handle(_reads::pick)
        .handle(_reads::compare)
        .handle(_reads::spectrogram)
        .handle(_actions::act)
        .handle(_actions::resolve)
        .handle(_actions::use_release)
        .handle(_actions::pick_files)
}

#[get("/jobs/{id}")]
pub(in crate::web) struct Job {
    id: Uuid,
}

#[view("jobs/id/page.html")]
pub(in crate::web) struct JobView {
    frame: Frame,
    /// None once the job is forgotten, which its history outlives.
    card: Option<Live<Card>>,
    /// None when nothing is known of the job: one removed before anything had
    /// happened to it leaves no history.
    sources: Option<Sources>,
    import_log: Option<String>,
}

impl Page for Job {
    type Cx = State<UiState>;
    type View = JobView;

    async fn load(&self, s: &State<UiState>) -> Result<JobView> {
        let app = &s.app;
        let (job, events) = tokio::try_join!(
            read(crate::db::job(&app.db, self.id)),
            read(crate::db::job_events(&app.db, self.id))
        )?;
        let known = job.is_some() || !events.is_empty();
        let sources = Sources::new(job.as_ref(), events);
        let import_log = job
            .as_ref()
            .and_then(|j| j.import_log.clone())
            .filter(|l| !l.trim().is_empty());
        let card = match job {
            Some(job) => {
                let job = read(job_view(app, job, false)).await?;
                Some(Card::of(app, job, None).await?)
            }
            None => None,
        };
        let heading = match &card {
            Some(card) => card.heading(),
            None if known => sources.title(),
            None => "Removed download".into(),
        };
        let view = JobView {
            frame: Frame::of(app, Tab::Downloads).await?.heading(Some(heading)),
            card: card.map(|card| card.into_live(app)),
            sources: known.then_some(sources),
            import_log,
        };
        if known {
            Ok(view)
        } else {
            Err(instead(StatusCode::NOT_FOUND, view).into())
        }
    }

    fn changes(&self, _: &State<UiState>) -> Changes {
        live::follow([Topic::Job(self.id)])
    }
}
