//! The Downloads tab: the jobs in hand, card by card, then the ones done with.

use std::collections::BTreeSet;

use askamastar::{Address as _, Changes, Page, get, view};
use axum::extract::State;
use axum::response::{Response, Result};
use koan_kit_web as kit;
use uuid::Uuid;

use super::Tab;
use super::library::Library;
use super::search::Search;
use crate::App;
use crate::jobs::views;
use crate::live::{self, Topic};
use crate::web::layout::Frame;
use crate::web::{Draw as _, MOST, PAGE, UiState, unread};

mod advice;
mod card;
pub(in crate::web) mod disclosures;
pub(in crate::web) mod job;
pub(in crate::web) mod sources;
pub(in crate::web) mod steps;

use card::Card;
use steps::{Act, ImportUrl, Step};

#[get("/")]
pub(in crate::web) struct Downloads {
    /// The words narrowing the jobs done with.
    filter: String,
    /// How many are shown of the jobs in hand, and of those done with.
    #[default(PAGE)]
    shown: i64,
    /// The jobs whose list of files is open.
    open: BTreeSet<Uuid>,
    /// Searches were once drawn here, at `/?q=…`.
    q: String,
    lossless: String,
}

impl Downloads {
    /// The same page with `job`'s list of files opened, or closed.
    fn toggled(&self, job: Uuid) -> Self {
        let mut open = self.open.clone();
        if !open.remove(&job) {
            open.insert(job);
        }
        self.open(open)
    }
}

#[view("downloads/page.html")]
pub(in crate::web) struct DownloadsView {
    frame: Frame,
    at: Downloads,
    live: Live,
    settled: Settled,
}

impl Page for Downloads {
    type Cx = State<UiState>;
    type View = DownloadsView;

    async fn load(&self, s: &State<UiState>) -> Result<DownloadsView> {
        if !self.q.trim().is_empty() {
            let search = Search::at()
                .q(vec![self.q.clone()])
                .lossless(&self.lossless);
            return Err(search.redirect().into());
        }
        let settled = Settled::newest(&s.app, self.shown, &self.filter).await?;
        Ok(DownloadsView {
            frame: Frame::of(&s.app, Tab::Downloads).await?,
            live: Live::of(&s.app, self).await?,
            at: self.clone(),
            settled,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([Topic::Jobs]).or(askamastar::watch(slsk_engine::changes())))
    }
}

/// A job that landed or was cancelled, as its one line.
struct Done {
    id: Uuid,
    /// What landed, as filed ("Artist — (Year) Album"), which is the
    /// confirmation a person wants; the query that asked for it otherwise.
    title: String,
    /// The album's page in the library, once it is filed.
    href: Option<String>,
    cancelled: bool,
}

impl From<crate::db::SettledJob> for Done {
    fn from(j: crate::db::SettledJob) -> Self {
        let title = match j.library_path.as_deref() {
            None => j.title,
            Some(path) => {
                let mut parts = path.rsplit('/');
                match (parts.next(), parts.next()) {
                    (Some(album), Some(artist)) => format!("{artist} — {album}"),
                    _ => path.to_string(),
                }
            }
        };
        let href = j
            .library_path
            .as_ref()
            .map(|path| Library::showing(path).to_string());
        Self {
            id: j.id,
            title,
            href,
            cancelled: j.status == "cancelled",
        }
    }
}

/// The jobs done with: the long part of the list, none of which moves.
struct Settled {
    /// Imported, or cancelled by someone: the newest shown.
    jobs: Vec<Done>,
    /// Older jobs exist beyond those shown.
    more: bool,
    /// Some job is done with, whether or not the filter shows it.
    any: bool,
}

impl Settled {
    async fn newest(app: &App, shown: i64, filter: &str) -> Result<Self, Response> {
        let shown = shown.clamp(1, MOST);
        let filter = filter.trim();
        let mut jobs = crate::db::settled_jobs(&app.db, shown + 1, filter)
            .await
            .map_err(unread)?;
        let more = shown < MOST && jobs.len() as i64 > shown;
        jobs.truncate(shown as usize);
        let any = !jobs.is_empty()
            || (!filter.is_empty()
                && !crate::db::settled_jobs(&app.db, 1, "")
                    .await
                    .map_err(unread)?
                    .is_empty());
        Ok(Self {
            jobs: jobs.into_iter().map(Done::from).collect(),
            more,
            any,
        })
    }
}

/// The jobs in hand: those waiting on a decision, then those on their way.
struct Live {
    /// Review, suspect, failed.
    attention: Vec<Card>,
    /// Downloading, importing, or waiting on a metadata service.
    underway: Vec<Card>,
}

impl Live {
    async fn of(app: &App, at: &Downloads) -> Result<Self, Response> {
        let active = crate::db::active_jobs(&app.db, at.shown.clamp(1, MOST))
            .await
            .map_err(unread)?;
        let (attention, underway) = views::job_views(app, active, true)
            .await
            .map_err(unread)?
            .into_iter()
            .map(|j| Card::listed(app, j, at))
            .partition(|c| c.warn);
        Ok(Self {
            attention,
            underway,
        })
    }

    fn is_empty(&self) -> bool {
        self.attention.is_empty() && self.underway.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::Downloads;

    #[test]
    fn a_list_of_files_opens_and_closes_in_the_address() {
        let (one, two) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let at = Downloads::at().filter("burial");
        let both = at.toggled(two).toggled(one);
        assert_eq!(
            both.to_string(),
            format!("/?filter=burial&open={one}&open={two}")
        );
        assert_eq!(both.toggled(one).toggled(two).to_string(), at.to_string());
    }
}
