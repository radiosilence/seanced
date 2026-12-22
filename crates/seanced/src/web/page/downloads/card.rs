//! One job's card, on the Downloads list or heading the job's own page, and
//! the disclosures on it that read their content when opened.

use askama::Template;
use axum::response::Response;
use axum::response::sse::Event;
use koan_kit_web as kit;
use uuid::Uuid;

use super::{
    Act, CompareTo, Downloads, FilesOf, PickOf, Resolve, SourcesOf, Spectrogram, Step, UseRelease,
};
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

/// A suggested next step for a job, with the reason in a person's terms.
pub(super) struct Advice {
    choice: Choice,
    label: &'static str,
    why: String,
}

/// What a suggestion does.
#[derive(PartialEq)]
pub(super) enum Choice {
    Step(Step),
    Release(String),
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
    fn as_is_blocked(&self) -> Option<&str> {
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

    /// The one action most likely right, and why: the judgement a person
    /// would otherwise make from the evidence on the card.
    pub(super) fn advice(&self) -> Option<Advice> {
        let j = &self.j;
        let next = |why: String| Advice {
            choice: Choice::Step(Step::Next),
            label: "Try another copy",
            why,
        };
        match j.status.as_str() {
            "review" => {
                let best = j.candidates.first();
                if let Some(c) = best
                    && c.missing == 0
                    && c.extra == 0
                    && c.distance <= 0.12
                {
                    return Some(Advice {
                        choice: Choice::Release(c.release_id.to_string()),
                        label: "Use this release",
                        why: format!(
                            "{} — {} lines up track for track; only details such as the credit differ.",
                            c.artist, c.title
                        ),
                    });
                }
                // Only once checked and found clean: an unchecked job may be
                // refused, and a suggestion has to be one that works.
                if best.is_none() && j.as_is_blocker.as_deref() == Some("") {
                    return Some(Advice {
                        choice: Choice::Step(Step::AsIs),
                        label: "Import as-is",
                        why: "MusicBrainz doesn't have this release, and the files are properly tagged.".into(),
                    });
                }
                if j.alternates > 0 {
                    return Some(next(match best {
                        None => "MusicBrainz doesn't have it and these files aren't tagged well enough to file; another copy may be.".into(),
                        Some(c) if c.missing > 0 => format!("This copy is missing {} tracks.", c.missing),
                        Some(_) => "No release fits these files closely.".into(),
                    }));
                }
                best.map(|c| Advice {
                    choice: Choice::Release(c.release_id.to_string()),
                    label: "Use the closest release",
                    why: "No other copy to try.".into(),
                })
            }
            "suspect" => {
                let flagged: Vec<_> = j
                    .analysis
                    .iter()
                    .filter(|t| {
                        !matches!(
                            t.verdict,
                            crate::analysis::Verdict::Lossless
                                | crate::analysis::Verdict::Uncertain
                        )
                    })
                    .collect();
                let padded = !flagged.is_empty()
                    && flagged.iter().all(|t| {
                        t.estimate
                            .as_deref()
                            .is_some_and(|e| e.contains("16-bit content"))
                    });
                if padded {
                    return Some(Advice {
                        choice: Choice::Step(Step::Approve),
                        label: "Import anyway",
                        why:
                            "Only padded: CD-quality audio in a 24-bit container. Nothing is lost."
                                .into(),
                    });
                }
                if j.alternates > 0 {
                    return Some(next(
                        "The audio may not be true lossless; another copy may be clean.".into(),
                    ));
                }
                Some(Advice {
                    choice: Choice::Step(Step::Approve),
                    label: "Import anyway",
                    why: "No other copy; the audio may not be true lossless.".into(),
                })
            }
            "failed" if j.alternates > 0 => Some(next("This copy couldn't be fetched.".into())),
            "failed" => Some(Advice {
                choice: Choice::Step(Step::Retry),
                label: "Retry",
                why: "No other copy was found.".into(),
            }),
            _ => None,
        }
    }

    /// Whether to show `step` among the other choices: it applies, and is not
    /// already the suggestion.
    pub(super) fn offer(&self, step: Step) -> bool {
        let j = &self.j;
        let applies = match step {
            Step::Approve => j.status == "suspect",
            Step::Next => {
                matches!(j.status.as_str(), "review" | "suspect" | "failed") && j.alternates > 0
            }
            Step::AsIs => {
                matches!(j.status.as_str(), "review" | "waiting") && self.as_is_blocked().is_none()
            }
            Step::Retry => matches!(j.status.as_str(), "failed" | "cancelled"),
            Step::Cancel => matches!(j.status.as_str(), "downloading" | "waiting"),
            Step::Finish => j.finishable && j.username.is_some(),
            Step::Remove => j.status != "importing",
            Step::Scam => {
                j.username.is_some() && !matches!(j.status.as_str(), "importing" | "imported")
            }
        };
        applies && self.advice().is_none_or(|a| a.choice != Choice::Step(step))
    }

    /// What the job needs from the person, in their terms; the reason
    /// underneath is the machine's.
    fn ask(&self) -> Option<&'static str> {
        let j = &self.j;
        match j.status.as_str() {
            "review" if j.candidates.is_empty() && self.as_is_blocked().is_some() => Some(
                "MusicBrainz has nothing that fits these files, and their tags are not enough to file them as they are. Correct the tags or try another copy.",
            ),
            "review" if j.candidates.is_empty() => Some(
                "MusicBrainz has nothing that fits these files. Import them as they are tagged, or try another copy.",
            ),
            "review" => Some(
                "Not sure which release this is. Pick the one that matches, or try another copy.",
            ),
            "waiting" if !j.candidates.is_empty() => Some(
                "MusicBrainz is down, and Discogs has these but none closely enough to file by itself. Pick one now, or it waits for MusicBrainz a little longer and then asks.",
            ),
            "suspect" => Some(
                "Some tracks may not be true lossless. Check the spectrograms, then import anyway or try another copy.",
            ),
            "failed" => Some("This one could not finish."),
            _ => None,
        }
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

/// One of a job card's disclosures, read from `url` when it opens and kept
/// open while the card is drawn again.
pub(super) struct Lazy {
    id: String,
    url: String,
    summary: String,
    placeholder: &'static str,
    class: &'static str,
}

impl Lazy {
    pub(super) fn sources(job: Uuid, alternates: usize) -> Self {
        let summary = match alternates {
            0 => "sources and history".into(),
            1 => "sources and history · 1 other copy".into(),
            n => format!("sources and history · {n} other copies"),
        };
        Self {
            id: format!("sources-{job}"),
            url: SourcesOf::at(job).to_string(),
            summary,
            placeholder: "Reading history…",
            class: "mt-2",
        }
    }

    pub(super) fn pick(job: Uuid) -> Self {
        Self {
            id: format!("pick-{job}"),
            url: PickOf::at(job).to_string(),
            summary: "choose files".into(),
            placeholder: "Reading files…",
            class: "mt-2",
        }
    }

    pub(super) fn files(job: Uuid) -> Self {
        Self {
            id: format!("files-{job}"),
            url: FilesOf::at(job).to_string(),
            summary: "files and their tags".into(),
            placeholder: "Reading tags…",
            class: "mt-2",
        }
    }

    /// Discogs ids hold a colon, which a selector would read as a pseudo-class.
    pub(super) fn compare(job: Uuid, release: &str) -> Self {
        Self {
            id: format!("cmp-{job}-{}", release.replace(':', "-")),
            url: CompareTo::at(job, release).to_string(),
            summary: "compare track by track".into(),
            placeholder: "Fetching the release…",
            class: "basis-full",
        }
    }

    /// As the card draws it: closed, reading `url` each time it opens.
    fn closed(&self) -> kit::Disclosure<'_> {
        kit::Disclosure::new(&self.summary)
            .id(&self.id)
            .ignore_morph()
            .class(self.class)
            .loads(&self.url, self.placeholder)
    }

    /// The handler's answer: `body` in place of the disclosure's own, which
    /// keeps its element and reads `url` again when next opened.
    pub(super) fn fill(&self, body: kit::Markup) -> Event {
        kit::Disclosure::fill(&self.id, body).into()
    }

    /// [`Lazy::fill`] as the whole answer.
    pub(super) fn answer(&self, body: kit::Markup) -> Response {
        askama_datastar::events([self.fill(body)])
    }
}
