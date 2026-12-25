//! One job's card, on the Downloads list or heading the job's own page.

use std::sync::Arc;

use askamastar::{Changes, Live, Part, view};
use axum::http::StatusCode;
use axum::response::Result;
use koan_kit_web as kit;
use uuid::Uuid;

use super::_actions::{Act, Resolve, Step, UseRelease};
use super::_reads::{Lazy, Spectrogram};
use crate::jobs::views::{self, Job};
use crate::live::{self, Topic};
use crate::web::routes::index::Downloads;
use crate::web::routes::library::Library;
use crate::web::routes::triage;
use crate::web::{read, status_label};
use crate::{App, db};

mod advice;
mod arriving;

use advice::{Advice, Choice};
use arriving::{Arriving, Importing, Shows};

#[view("jobs/id/card.html")]
pub(in crate::web) struct Card {
    pub(in crate::web) j: Job,
    id: Uuid,
    /// The list it is on. None on the job's own page, which shows everything
    /// known about it rather than linking to it.
    on: Option<Arc<Downloads>>,
    /// Drawn among those that need a decision.
    pub(in crate::web) warn: bool,
    /// Whether a Discogs release can be applied as well as a MusicBrainz one.
    discogs: bool,
    /// The job's peer is banned.
    banned: bool,
    wait: Option<Live<Arriving>>,
    transfer: Option<Live<Arriving>>,
    /// The list of files, where it is open.
    files: Option<Live<Arriving>>,
    importing: Option<Live<Importing>>,
}

impl Part for Card {
    type Key = (Uuid, Option<Arc<Downloads>>);
    type Cx = Arc<App>;

    fn key(&self) -> Self::Key {
        (self.id, self.on.clone())
    }

    async fn load((id, on): Self::Key, app: &Arc<App>) -> Result<Self> {
        let job = read(db::job(&app.db, id)).await?;
        let job = job.ok_or(StatusCode::NOT_FOUND)?;
        let job = read(views::job_view(app, job, false)).await?;
        Self::of(app, job, on).await
    }

    /// Which list it is in is for the page, which follows the status of every
    /// job.
    fn changes((id, on): Self::Key, _: &Arc<App>) -> Changes {
        let bans = on.is_none().then_some(Topic::Bans);
        live::follow([Topic::Job(id)].into_iter().chain(bans))
    }
}

impl Card {
    pub(in crate::web) async fn of(
        app: &Arc<App>,
        j: Job,
        on: Option<Arc<Downloads>>,
    ) -> Result<Self> {
        let id = j.fetch.job;
        let warn = matches!(j.status.as_str(), "review" | "suspect" | "failed");
        let open = !j.fetch.files.is_empty()
            && on.as_ref().is_none_or(|on| !warn && on.open.contains(&id));
        let arriving = async |shows, shown: bool| match shown {
            true => Arriving::live((j.fetch.clone(), shows), app)
                .await
                .map(Some),
            false => Ok(None),
        };
        let downloading = j.status == "downloading";
        Ok(Self {
            wait: arriving(Shows::Wait, downloading).await?,
            transfer: arriving(Shows::Total, downloading).await?,
            files: arriving(Shows::Files, open).await?,
            importing: match j.status.as_str() {
                "importing" => Some(Importing::live(id, app).await?),
                _ => None,
            },
            discogs: app.jobs.discogs(),
            banned: j
                .username
                .as_deref()
                .zip(app.session.engine())
                .is_some_and(|(u, e)| e.is_banned(u)),
            id,
            on,
            warn,
            j,
        })
    }

    /// What was fetched, as the peer named it: the folder and the one above,
    /// which is usually the artist. The query that found it otherwise.
    pub(in crate::web) fn heading(&self) -> String {
        self.j
            .folder
            .as_deref()
            .and_then(crate::web::folder_heading)
            .unwrap_or_else(|| self.j.title.clone())
    }

    /// The job's own page, unless this is it.
    fn page(&self) -> String {
        if self.on.is_none() {
            String::new()
        } else {
            super::Job::at(self.id).to_string()
        }
    }

    fn tone(&self) -> kit::Tone {
        if self.warn {
            kit::Tone::Warn
        } else {
            kit::Tone::Neutral
        }
    }

    /// The album's page in the library, once the job filed it.
    fn filed(&self) -> Option<String> {
        self.j
            .library_path
            .as_ref()
            .map(|path| Library::showing(path).to_string())
    }

    fn verdict(&self, t: &crate::analysis::TrackAnalysis) -> &'static str {
        t.label()
    }

    /// Where a step posts.
    fn step(&self, step: Step) -> String {
        Act::at(self.id, step).to_string()
    }

    /// Where choosing one of the candidate releases posts.
    fn resolve(&self, release: &str) -> String {
        Resolve::at(self.id, release).to_string()
    }

    /// Where taking a suggestion posts.
    fn take(&self, advice: &Advice) -> String {
        match &advice.choice {
            Choice::Step(step) => self.step(*step),
            Choice::Release(release) => self.resolve(release),
        }
    }

    /// `button`, posting to `to` and known by it: one that appears before it on an open page would otherwise become it,
    /// and be pressed in its place by whoever has it focused.
    fn press<'a>(&'a self, button: kit::Button<'a>, to: String) -> kit::Button<'a> {
        button.id(to.clone()).busy_key(self.j.id.as_str()).post(to)
    }

    /// The steps on offer beside what is suggested.
    fn steps(&self) -> impl Iterator<Item = kit::Button<'_>> {
        let steps = [
            (Step::Approve, "Import anyway"),
            (Step::Next, "Try another copy"),
            (Step::AsIs, "Import as-is"),
            (Step::Retry, "Retry"),
            (Step::Cancel, "Cancel"),
            (Step::Finish, "Mark complete"),
        ];
        let offered = steps.into_iter().filter(|(step, _)| self.offer(*step));
        offered.map(|(step, label)| {
            let button = self.press(kit::Button::bordered(label), self.step(step));
            match step {
                // It comes once a file has arrived, and has to come where no button is, or it is pressed in that one's
                // place: into the gap after these, or on a phone, which has none, at the end.
                Step::Finish => button.class("max-sm:order-last").attr(
                    "title",
                    "Stop waiting for the files still to come and import what has arrived",
                ),
                _ => button,
            }
        })
    }

    /// What opens the list of files, or closes it. It is always open on the
    /// job's own page.
    fn toggle(&self) -> Option<kit::Button<'static>> {
        let on = self.on.as_ref().filter(|_| !self.warn)?;
        let (count, open) = (self.j.fetch.files.len(), self.files.is_some());
        let arrow = if open { "▾" } else { "▸" };
        let button = kit::Button::quiet(format!("{arrow} {count} files"))
            .class("mt-1.5 px-0")
            .href(on.toggled(self.id))
            .stay()
            .attr("aria-expanded", open.to_string());
        (count > 0).then_some(button)
    }

    fn release_hint(&self) -> &'static str {
        if self.discogs {
            "MusicBrainz or Discogs release id or link"
        } else {
            "MusicBrainz release id or link"
        }
    }

    /// How much of an import's current stage is done, when it counts.
    fn stage(&self) -> Option<kit::Meter<'static>> {
        let total = self.j.stage_total?;
        let done = self.j.stage_done.unwrap_or_default();
        Some(
            kit::Meter::new(done, total.max(1))
                .label(format!(
                    "{} of {} checked",
                    kit::size(done),
                    kit::size(total)
                ))
                .class("mt-2"),
        )
    }

    fn label(&self) -> &'static str {
        if self.j.status == "importing" && self.j.stage.is_none() {
            return "queued to file";
        }
        status_label(&self.j.status)
    }

    /// The query that started the job, when the heading shows something else.
    fn asked(&self) -> Option<&str> {
        self.j.folder.as_ref().map(|_| self.j.title.as_str())
    }

    /// Why an import as-is would be refused, when it has been checked and
    /// would be.
    pub(in crate::web) fn as_is_blocked(&self) -> Option<&str> {
        self.j.as_is_blocker.as_deref().filter(|b| !b.is_empty())
    }

    /// The blocker, unless the job's error already says the same.
    fn as_is_blocker_line(&self) -> Option<&str> {
        self.as_is_blocked()
            .filter(|b| self.j.error.as_deref() != Some(*b))
    }

    fn at(&self, at: &chrono::DateTime<chrono::Utc>) -> i64 {
        at.timestamp_millis()
    }

    fn cause(&self, c: &str) -> String {
        triage::cause_label(c).to_lowercase()
    }

    /// Whether the card offers releases to choose from: in review, and
    /// while waiting on MusicBrainz, when a person may name the release
    /// rather than wait the outage out.
    fn choosing(&self) -> bool {
        matches!(self.j.status.as_str(), "review" | "waiting")
    }

    fn sources(&self) -> Lazy {
        Lazy::sources(self.id, self.j.alternates)
    }

    fn pick(&self) -> Lazy {
        Lazy::pick(self.id)
    }

    fn tags(&self) -> Lazy {
        Lazy::files(self.id)
    }

    fn compare(&self, release: &str) -> Lazy {
        Lazy::compare(self.id, release)
    }
}
