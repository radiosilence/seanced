//! The Downloads tab: the jobs in hand, card by card, then the ones done
//! with; each job's own page; and what can be done to a job. An action
//! changes the job and says nothing more: the open page shows the change,
//! which is the confirmation.

use std::collections::{BTreeSet, HashSet};

use askama::Template;
use askamastar::{Address as _, Back, Changes, Page, get, post, view};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response, Result};
use koan_kit_web as kit;
use uuid::Uuid;

use super::Tab;
use crate::App;
use crate::jobs::views;
use crate::live::Topic;
use crate::web::layout::{Frame, changes};
use crate::web::{Draw as _, MOST, PAGE, UiState, failed, place_url};

pub(in crate::web) mod card;
pub(in crate::web) mod job;

use card::{Card, Lazy};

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
            let search = place_url("/search", &[("q", &self.q), ("lossless", &self.lossless)]);
            return Err(Redirect::to(&search).into());
        }
        let settled = Settled::newest(&s.app, self.shown, &self.filter).await?;
        Ok(DownloadsView {
            frame: Frame::of(&s.app, Tab::Downloads).await,
            live: Live::of(&s.app, self).await?,
            at: self.clone(),
            settled,
        })
    }

    fn changes(&self, s: &State<UiState>) -> Option<Changes> {
        Some(changes(s, &[Topic::Jobs]))
    }
}

/// A read that failed, as the page's answer: an open page is left as it is
/// and asks again.
fn unread(e: impl Into<anyhow::Error>) -> Response {
    tracing::warn!(error = ?e.into(), "could not read jobs");
    (
        StatusCode::SERVICE_UNAVAILABLE,
        "The jobs could not be read. Try again.",
    )
        .into_response()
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
            .map(|path| place_url("/library", &[("album", path)]));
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

/// An action taken: any earlier error cleared and the page's question
/// closed.
fn accepted() -> Response {
    askama_datastar::events([
        kit::Flash::region().patch().into(),
        kit::Confirm::close().into(),
    ])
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

/// A job's current source, the other copies it can move to, and its history.
#[derive(Template)]
#[template(path = "downloads/sources.html")]
pub(in crate::web) struct Sources {
    current: Option<SourceLine>,
    others: Vec<SourceLine>,
    events: Vec<crate::db::JobEvent>,
}

/// Where a job's files come from, or could.
struct SourceLine {
    /// The peer, or the host of a download link.
    from: String,
    /// The peer's profile; none for a link.
    profile: Option<String>,
    /// The folder, and where it is in the peer's shares.
    folder: Option<(String, String)>,
    /// Files and bytes the search found there; none when not recorded.
    found: Option<(usize, u64)>,
}

impl SourceLine {
    fn peer(username: &str, folder: Option<(&str, &[u8])>, found: Option<(usize, u64)>) -> Self {
        Self {
            from: username.to_string(),
            profile: Some(crate::web::profile_href(username)),
            folder: folder.map(|(f, raw)| {
                (
                    f.to_string(),
                    crate::web::browse_href(username, &super::browse::key(raw)),
                )
            }),
            found,
        }
    }
}

impl Sources {
    pub(in crate::web) fn new(
        job: Option<&crate::db::Job>,
        events: Vec<crate::db::JobEvent>,
    ) -> Self {
        use crate::db::Source;
        let current = job.map(|j| match &j.source.0 {
            Source::Soulseek {
                username,
                folder,
                folder_raw,
            } => SourceLine::peer(username, Some((folder, folder_raw)), None),
            Source::Files {
                username, folder, ..
            } => SourceLine::peer(username, folder.as_deref().map(|f| (f, f.as_bytes())), None),
            Source::Url { url } => SourceLine {
                from: crate::jobs::host(url),
                profile: None,
                folder: None,
                found: None,
            },
        });
        let others = job
            .map(|j| {
                j.alternates
                    .0
                    .iter()
                    .map(|a| {
                        let found = (!a.files.is_empty())
                            .then(|| (a.files.len(), a.files.iter().map(|f| f.1).sum()));
                        SourceLine::peer(&a.username, Some((&a.folder, &a.folder_raw)), found)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            current,
            others,
            events,
        }
    }

    pub(in crate::web) fn title(&self) -> String {
        self.events
            .last()
            .map_or_else(String::new, |e| e.title.clone())
    }

    fn outcome(&self, outcome: &str) -> &'static str {
        match outcome {
            "imported" => "imported",
            "review" => "held for a choice of release",
            "suspect" => "held to check quality",
            "failed" => "failed",
            "fallback" => "moved to another copy",
            "deferred" => "put off",
            _ => "other",
        }
    }
    fn cause(&self, cause: &str) -> &'static str {
        super::triage::cause_label(cause)
    }
    fn ago(&self, at: &chrono::DateTime<chrono::Utc>) -> kit::Time<'static> {
        crate::web::ago(*at)
    }
    fn size(&self, bytes: &u64) -> String {
        kit::size(*bytes)
    }
}

/// A message in place of what a disclosure would have shown.
#[derive(Template)]
#[template(path = "downloads/trouble.html")]
struct Trouble {
    error: String,
}

#[get("/jobs/{id}/sources")]
pub(in crate::web) struct SourcesOf {
    id: Uuid,
}

/// A card's sources and history, read when it is opened.
pub(in crate::web) async fn sources(
    State(s): State<UiState>,
    SourcesOf { id }: SourcesOf,
) -> Response {
    let (job, events) = tokio::join!(
        crate::db::job(&s.app.db, id),
        crate::db::job_events(&s.app.db, id)
    );
    match (job, events) {
        (Ok(job), Ok(events)) => {
            Lazy::sources(id, job.as_ref().map_or(0, |j| j.alternates.0.len()))
                .answer(Sources::new(job.as_ref(), events).markup())
        }
        (Err(e), _) | (_, Err(e)) => Lazy::sources(id, 0).answer(
            Trouble {
                error: format!("Couldn't read the history: {e:#}"),
            }
            .markup(),
        ),
    }
}

/// A job's files and the tags they carry, read when its card asks: the
/// evidence for a choice, which the card itself does not hold.
#[derive(Template)]
#[template(path = "downloads/files.html")]
struct Files {
    error: Option<String>,
    /// Each album the tags name, with a MusicBrainz search for it.
    albums: Vec<(String, String)>,
    tracks: Vec<sift::meta::Track>,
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

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use uuid::Uuid;

    use super::{Downloads, Sources};
    use crate::web::browse_href;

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

    #[test]
    fn sources_link_folders_by_their_bytes_and_skip_unrecorded_counts() {
        use crate::db::{Alternate, Job as Row, Source};
        let raw = b"music\\caf\xe9".to_vec();
        let row = Row::new(
            "me".into(),
            "a".into(),
            Source::Soulseek {
                username: "peer".into(),
                folder: String::from_utf8_lossy(&raw).into_owned(),
                folder_raw: raw.clone(),
            },
            vec![
                Alternate {
                    username: "old".into(),
                    folder: "x".into(),
                    folder_raw: b"x".to_vec(),
                    files: Vec::new(),
                },
                Alternate {
                    username: "new".into(),
                    folder: "y".into(),
                    folder_raw: b"y".to_vec(),
                    files: vec![(b"y\\1.flac".to_vec(), 10), (b"y\\2.flac".to_vec(), 5)],
                },
            ],
        );
        let view = Sources::new(Some(&row), Vec::new());
        let current = view.current.as_ref().unwrap();
        assert_eq!(
            current.folder.as_ref().unwrap().1,
            browse_href("peer", &URL_SAFE_NO_PAD.encode(&raw))
        );
        let found: Vec<_> = view.others.iter().map(|o| o.found).collect();
        assert_eq!(found, [None, Some((2, 15))]);
        assert!(
            askama::Template::render(&view)
                .unwrap()
                .contains("2 files · 15 B")
        );
    }
}
