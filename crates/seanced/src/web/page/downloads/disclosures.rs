//! The disclosures on a job's card that read their content when opened: its
//! files and their tags, which of them to fetch, and how they compare with a
//! release.

use std::collections::HashSet;

use askama::Template;
use askamastar::{get, post};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::sse::Event;
use axum::response::{IntoResponse as _, Response};
use koan_kit_web as kit;
use uuid::Uuid;

use super::sources::SourcesOf;
use crate::App;
use crate::jobs::views;
use crate::web::{Draw as _, UiState};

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
    pub(super) fn closed(&self) -> kit::Disclosure<'_> {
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

/// A message in place of what a disclosure would have shown.
#[derive(Template)]
#[template(path = "downloads/trouble.html")]
pub(super) struct Trouble {
    pub(super) error: String,
}

/// A job's files and the tags they carry, read when its card asks: the
/// evidence for a choice, which the card itself does not hold.
#[derive(Template)]
#[template(path = "downloads/files.html")]
struct Files {
    error: Option<String>,
    /// Each album the tags name, with a MusicBrainz search for it.
    albums: Vec<(String, String)>,
    pub(super) tracks: Vec<sift::meta::Track>,
}

impl Files {
    fn position(&self, t: &sift::meta::Track) -> String {
        match (t.disc, t.track) {
            (Some(d), Some(n)) if t.disc_total.unwrap_or(d) > 1 => format!("{d}-{n}"),
            (_, Some(n)) => n.to_string(),
            _ => "?".into(),
        }
    }
    fn length(&self, t: &sift::meta::Track) -> String {
        let s = t.duration.as_secs();
        format!("{}:{:02}", s / 60, s % 60)
    }
    fn quality(&self, t: &sift::meta::Track) -> String {
        let mut q = t.format.clone();
        if let Some(b) = t.bit_depth {
            q += &format!(" {b}-bit");
        }
        if let Some(r) = t.sample_rate {
            q += &format!(" {} kHz", f64::from(r) / 1000.0);
        }
        q
    }
    fn name(&self, t: &sift::meta::Track) -> String {
        t.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

#[get("/jobs/{id}/files")]
pub(in crate::web) struct FilesOf {
    id: Uuid,
}

pub(in crate::web) async fn files(State(s): State<UiState>, FilesOf { id }: FilesOf) -> Response {
    let (tracks, error) = match s.app.jobs.tracks(id).await {
        Ok(mut t) => {
            t.sort_by_key(|t| (t.disc, t.track, t.path.clone()));
            (t, None)
        }
        Err(e) => (Vec::new(), Some(format!("Couldn't read the files: {e:#}"))),
    };
    let mut albums: Vec<(String, String)> = Vec::new();
    for t in &tracks {
        let artist = t.album_artist.as_ref().or(t.artist.as_ref());
        let shown = match (artist, &t.album) {
            (Some(a), Some(b)) => format!("{a} — {b}"),
            (None, Some(b)) => b.clone(),
            _ => continue,
        };
        if albums.iter().any(|(s, _)| *s == shown) {
            continue;
        }
        let query = [artist.cloned(), t.album.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        let search = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("query", &query)
            .append_pair("type", "release")
            .append_pair("method", "indexed")
            .finish();
        albums.push((shown, format!("https://musicbrainz.org/search?{search}")));
    }
    Lazy::files(id).answer(
        Files {
            error,
            albums,
            tracks,
        }
        .markup(),
    )
}

/// The files of a downloading job, each ticked to fetch or not.
#[derive(Template)]
#[template(path = "downloads/pick.html")]
struct Pick {
    id: Uuid,
    error: Option<String>,
    files: Vec<views::JobFile>,
}

impl Pick {
    async fn of(app: &App, id: Uuid, error: Option<String>) -> Self {
        let files = match crate::db::job(&app.db, id).await {
            Ok(Some(job)) => views::job_view(app, job, true)
                .await
                .map(|j| j.files)
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        Self { id, error, files }
    }
    fn size(&self, n: &u64) -> String {
        kit::size(*n)
    }
}

#[get("/jobs/{id}/pick")]
pub(in crate::web) struct PickOf {
    id: Uuid,
}

pub(in crate::web) async fn pick(State(s): State<UiState>, PickOf { id }: PickOf) -> Response {
    Lazy::pick(id).answer(Pick::of(&s.app, id, None).await.markup())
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
    let pick = Pick::of(&s.app, id, error).await.markup();
    Lazy::pick(id).answer(pick)
}

/// A job's files against one release, track by track, as beets shows a
/// match before it is taken.
#[derive(Template)]
#[template(path = "downloads/compare.html")]
struct Compare {
    error: Option<String>,
    cmp: Option<sift::Comparison>,
}

impl Compare {
    fn dist(&self, d: &f64) -> String {
        format!("{d:.2}")
    }
    fn delta(&self, d: &f64) -> String {
        format!("{d:+.0}s")
    }
}

#[get("/jobs/{id}/compare/{release}")]
pub(in crate::web) struct CompareTo {
    id: Uuid,
    release: String,
}

pub(in crate::web) async fn compare(
    State(s): State<UiState>,
    CompareTo { id, release }: CompareTo,
) -> Response {
    let Some(release) = crate::library::release_id(&release) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (cmp, error) = match s.app.jobs.compare(id, &release).await {
        Ok(c) => (Some(c), None),
        Err(e) => (None, Some(format!("Couldn't compare: {e:#}"))),
    };
    Lazy::compare(id, &release).answer(Compare { error, cmp }.markup())
}

#[get("/jobs/{id}/spectrogram/{n}")]
pub(in crate::web) struct Spectrogram {
    id: Uuid,
    n: u32,
}

/// Behind the session layer like everything else: a spectrogram is a
/// picture of someone's music.
pub(in crate::web) async fn spectrogram(
    State(s): State<UiState>,
    Spectrogram { id, n }: Spectrogram,
) -> Response {
    match tokio::fs::read(s.app.jobs.spectrogram(id, n)).await {
        Ok(png) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "private, max-age=3600"),
            ],
            png,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}
