//! A job's own page, under the Downloads tab: its card while it exists,
//! then where its files come from, what has happened to it, and the log of
//! its import.

use askamastar::{Changes, Live, Page, Part as _, get, instead, view};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Result;
use koan_kit_web as kit;
use uuid::Uuid;

use super::Tab;
use super::card::Card;
use super::sources::Sources;
use crate::jobs::views::job_view;
use crate::live::{self, Topic};
use crate::web::layout::Frame;
use crate::web::{Draw as _, UiState, unread};

#[get("/jobs/{id}")]
pub(in crate::web) struct Job {
    id: Uuid,
}

#[view("downloads/job.html")]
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
        let (job, events) = tokio::join!(
            crate::db::job(&app.db, self.id),
            crate::db::job_events(&app.db, self.id)
        );
        let (job, events) = (job.map_err(unread)?, events.map_err(unread)?);
        let known = job.is_some() || !events.is_empty();
        let sources = Sources::new(job.as_ref(), events);
        let import_log = job
            .as_ref()
            .and_then(|j| j.import_log.clone())
            .filter(|l| !l.trim().is_empty());
        let card = match job {
            Some(job) => {
                let job = job_view(app, job, false).await.map_err(unread)?;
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

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([Topic::Job(self.id)]))
    }
}
