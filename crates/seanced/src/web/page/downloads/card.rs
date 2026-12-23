//! One job's card, on the Downloads list or heading the job's own page.

use askama::Template;
use koan_kit_web as kit;
use uuid::Uuid;

use super::Downloads;
use super::advice::{Advice, Choice};
use super::disclosures::{Lazy, Spectrogram};
use super::steps::{Act, Resolve, Step, UseRelease};
use crate::App;
use crate::jobs::views::{self, Job};
use crate::web::{percent, status_label};

#[derive(Template)]
#[template(path = "downloads/card.html")]
pub(in crate::web) struct Card {
    pub(in crate::web) j: Job,
    id: Uuid,
    /// Drawn among those that need a decision.
    pub(in crate::web) warn: bool,
    /// On the job's own page, which shows everything known about it rather
    /// than linking to it.
    full: bool,
    /// The job's place in its peer's queue, while it waits there.
    place: Option<u32>,
    /// Whether a Discogs release can be applied as well as a MusicBrainz one.
    discogs: bool,
    /// The list of files is open, so it is drawn.
    open: bool,
    /// Where that list is the other way: open or closed. Empty on the job's
    /// own page, where it is always open.
    toggle: String,
    /// The job's peer is banned.
    banned: bool,
}

impl Card {
    /// On the Downloads list at `at`.
    pub(super) fn listed(app: &App, j: Job, at: &Downloads) -> Self {
        let mut card = Self::full(app, j);
        card.full = false;
        card.open = at.open.contains(&card.id);
        card.toggle = at.toggled(card.id).to_string();
        card
    }

    /// On the job's own page.
    pub(super) fn full(app: &App, j: Job) -> Self {
        let warn = matches!(j.status.as_str(), "review" | "suspect" | "failed");
        let id = Uuid::parse_str(j.id.as_str()).unwrap_or_default();
        let place = app.jobs.place(id);
        let banned = j
            .username
            .as_deref()
            .zip(app.session.engine())
            .is_some_and(|(u, e)| e.is_banned(u));
        Self {
            j,
            id,
            warn,
            full: true,
            place,
            discogs: app.jobs.discogs(),
            open: true,
            toggle: String::new(),
            banned,
        }
    }

    /// What was fetched, as the peer named it: the folder and the one above,
    /// which is usually the artist. The query that found it otherwise.
    pub(super) fn heading(&self) -> String {
        self.j
            .folder
            .as_deref()
            .and_then(crate::web::folder_heading)
            .unwrap_or_else(|| self.j.title.clone())
    }

    /// The job's own page, unless this is it.
    fn page(&self) -> String {
        if self.full {
            String::new()
        } else {
            super::job::Job::at(self.id).to_string()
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
            .map(|path| crate::web::page::library::Library::showing(path).to_string())
    }

    fn verdict(&self, t: &crate::analysis::TrackAnalysis) -> &'static str {
        t.label()
    }

    /// What the transfer does not say: why a download is not moving
    /// (nothing has arrived yet, or the rest waits in the peer's queue), or
    /// how much a fetch whose size is unknown has received.
    fn wait(&self) -> Option<String> {
        let j = &self.j;
        if let Some(host) = &j.host {
            return match (j.downloaded_bytes, j.total_bytes) {
                (0, _) => Some(format!("waiting for {host}")),
                (got, 0) => Some(format!("{} so far", kit::size(got))),
                _ => None,
            };
        }
        if self.moving() {
            return None;
        }
        let peer = j.username.as_deref().unwrap_or("the peer");
        match self.place {
            Some(p) if j.downloaded_bytes == 0 => Some(format!("place {p} in {peer}'s queue")),
            Some(p) => Some(format!("rest at place {p} in {peer}'s queue")),
            None if j.downloaded_bytes == 0 => Some("waiting for the peer".to_string()),
            None => None,
        }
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

    /// The download as it arrives, moved on from the engine's reading until
    /// the next.
    fn transfer(&self) -> kit::Transfer<'static> {
        let j = &self.j;
        kit::Transfer::new(j.downloaded_bytes, j.total_bytes)
            .rate(j.bytes_per_sec, j.measured_at.timestamp_millis())
            .label("download")
            .id(format!("got-{}", self.id))
            .class("mt-2")
    }

    /// One file of it.
    fn file_transfer(&self, f: &views::JobFile, n: &usize) -> kit::Transfer<'static> {
        kit::Transfer::new(f.bytes, f.size)
            .id(format!("got-{}-{n}", self.id))
            .rate(f.bytes_per_sec, f.measured_at.timestamp_millis())
            .label(format!("{} downloading", f.name))
            .class("basis-full")
    }

    fn files_label(&self) -> String {
        let arrow = if self.open { "▾" } else { "▸" };
        format!("{arrow} {} files", self.j.files.len())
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

    fn file_progress(&self, f: &views::JobFile) -> String {
        if let Some(e) = &f.error {
            return format!("{} · {e}", f.state);
        }
        match f.state.as_str() {
            "completed" => kit::size(f.size),
            _ if f.bytes == 0 => f.state.clone(),
            _ => format!(
                "{} of {} ({}%)",
                kit::size(f.bytes),
                kit::size(f.size),
                percent(f.bytes, f.size)
            ),
        }
    }

    /// The query that started the job, when the heading shows something else.
    fn asked(&self) -> Option<&str> {
        self.j.folder.as_ref().map(|_| self.j.title.as_str())
    }

    /// Why an import as-is would be refused, when it has been checked and
    /// would be.
    pub(super) fn as_is_blocked(&self) -> Option<&str> {
        self.j.as_is_blocker.as_deref().filter(|b| !b.is_empty())
    }

    /// The blocker, unless the job's error already says the same.
    fn as_is_blocker_line(&self) -> Option<&str> {
        self.as_is_blocked()
            .filter(|b| self.j.error.as_deref() != Some(*b))
    }

    /// Whether bytes are arriving, as the transfer draws it.
    fn moving(&self) -> bool {
        self.j.bytes_per_sec > 0
    }

    fn at(&self, at: &chrono::DateTime<chrono::Utc>) -> i64 {
        at.timestamp_millis()
    }

    fn cause(&self, c: &str) -> String {
        crate::web::page::triage::cause_label(c).to_lowercase()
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

    fn files(&self) -> Lazy {
        Lazy::files(self.id)
    }

    fn compare(&self, release: &str) -> Lazy {
        Lazy::compare(self.id, release)
    }
}
