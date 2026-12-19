use crate::{App, db, db::Source, social::bans::set_ban};
use anyhow::Result;
use slsk_engine::{TransferView, slsk_proto::RawStr};
use uuid::Uuid;
pub(crate) struct Transfer {
    pub id: String,
    pub username: String,
    pub filename: String,
    pub size: u64,
    /// Bytes moved, as last measured.
    pub bytes: u64,
    /// Bytes per second, as last measured.
    pub speed: u64,
    /// When `bytes` and `speed` were measured. The same until either
    /// changes, so a client drawing progress between measurements can tell a
    /// new one from the last.
    pub measured_at: chrono::DateTime<chrono::Utc>,
    pub state: String,
    /// Position in the uploader's queue, when they have said.
    pub place: Option<u32>,
    pub error: Option<String>,
}

/// A measurement's instant, from milliseconds since the Unix epoch.
fn instant(ms: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default()
}

impl From<TransferView> for Transfer {
    fn from(t: TransferView) -> Self {
        Self {
            id: t.id.to_string(),
            username: t.username,
            filename: t.filename.to_string_lossy(),
            size: t.size,
            bytes: t.reading.bytes,
            speed: t.reading.speed,
            measured_at: instant(t.reading.at),
            state: t.state.into(),
            place: t.place,
            error: t.error,
        }
    }
}

pub(crate) struct JobFile {
    pub name: String,
    /// The file's path within the album, which `skipJobFiles` takes.
    pub path: String,
    pub size: u64,
    /// Bytes arrived, as last measured.
    pub bytes: u64,
    /// Bytes a second, as last measured, while it transfers.
    pub bytes_per_sec: u64,
    /// When `bytes` and `bytes_per_sec` were measured; the same until either
    /// changes.
    pub measured_at: chrono::DateTime<chrono::Utc>,
    /// Its place in the peer's upload queue, while it waits there.
    pub place: Option<u32>,
    pub state: String,
    pub error: Option<String>,
}

pub(crate) struct TriageCause {
    /// peer_failed, peer_queue_full, url_failed, stalled_peer, corrupt_copy, no_audio, requested, untagged, no_candidates,
    /// incomplete, extra_files, weak_match, lossy_source, upsampled,
    /// mb_unavailable, discogs_unavailable or import_error.
    pub cause: String,
    pub count: usize,
    pub examples: Vec<TriageEvent>,
}

pub(crate) struct TriageEvent {
    /// The job, if it still exists; its history outlives it.
    pub job_id: String,
    pub title: String,
    pub at: chrono::DateTime<chrono::Utc>,
    /// The release that produced this outcome.
    pub version: String,
    pub outcome: String,
    pub detail: Option<String>,
}

pub(crate) struct Job {
    pub id: String,
    pub title: String,
    /// downloading, importing, waiting (the import is put off until MusicBrainz
    /// or Discogs answers again; `error` says which), imported, review (the
    /// tagger could not choose a release), suspect (the audio looks
    /// transcoded), failed, cancelled, or removing (on its way out after
    /// `removeJob`).
    pub status: String,
    pub error: Option<String>,
    pub username: Option<String>,
    /// The folder on the peer it is fetched from: the album's, for one
    /// downloaded from a browse; null for a fetch from a URL, and for files
    /// picked from more than one folder.
    pub folder: Option<String>,
    /// For a downloading job asking nothing of its peer yet, why: as much
    /// of ours as the per-peer limits allow is already with that peer, or
    /// the peer refused files for a full queue and is asked again once what
    /// it is sending has arrived.
    pub held: Option<String>,
    /// For a job started by `importUrl`, the host its file comes from. The
    /// URL itself is not given back: download links carry access tokens.
    pub host: Option<String>,
    /// Other sources that matched the same request, tried if this one fails;
    /// `nextSource` moves to the next one on request.
    pub alternates: usize,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    /// Bytes a second across its files, as last measured.
    pub bytes_per_sec: u64,
    /// When `downloaded_bytes` and `bytes_per_sec` were measured: the latest
    /// of its files' measurements, so the same until one changes, for a
    /// client drawing progress between them.
    pub measured_at: chrono::DateTime<chrono::Utc>,
    /// Why it last moved to another source (peer_failed, peer_queue_full,
    /// stalled_peer, corrupt_copy, requested, …) and the peer it left; null
    /// if it never moved.
    pub moved_because: Option<String>,
    pub moved_from: Option<String>,
    /// For a downloading job: some of its music has arrived, so
    /// `finishDownload` would import it.
    pub finishable: bool,
    pub files: Vec<JobFile>,
    /// For a job in review, or waiting on MusicBrainz when Discogs has
    /// releases close but not close enough to apply: releases to choose
    /// from. Resolve with `resolveJob(id, releaseId)`.
    pub candidates: Vec<Candidate>,
    pub library_path: Option<String>,
    /// Per-track spectral analysis, taken before import. A job held as
    /// `suspect` failed it; `approveJob` imports it anyway.
    pub analysis: Vec<crate::analysis::TrackAnalysis>,
    pub import_log: Option<String>,
    /// For a job in review: why `importAsIs` would be refused, or empty when
    /// it would be accepted; null when not yet checked.
    pub as_is_blocker: Option<String>,
    /// For a waiting job, when its import is tried again.
    pub retry_at: Option<chrono::DateTime<chrono::Utc>>,
    /// While importing, what the import is doing now: "checking the audio",
    /// "searching MusicBrainz", "waiting on MusicBrainz (HTTP 503)",
    /// "writing tags", "moving into the library" and so on.
    pub stage: Option<String>,
    /// When the current stage began, to tell a slow step from a stuck one.
    pub stage_since: Option<chrono::DateTime<chrono::Utc>>,
    /// When a wait the stage is ends.
    pub stage_until: Option<chrono::DateTime<chrono::Utc>>,
    /// Bytes of the stage's work done and in all, when it is counted (the
    /// spectral check).
    pub stage_done: Option<u64>,
    pub stage_total: Option<u64>,
    /// MusicBrainz requests made since this import began, retries included.
    pub musicbrainz_requests: Option<u64>,
    /// MusicBrainz's rate-limit budget, remaining and in all, as the service
    /// last reported it.
    pub musicbrainz_remaining: Option<u64>,
    pub musicbrainz_limit: Option<u64>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

pub(crate) async fn job_view(app: &App, job: db::Job, with_files: bool) -> Result<Job> {
    let rows = db::job_files(&app.db, job.id).await?;
    let moved = db::last_moves(&app.db, &[job.id]).await?.remove(&job.id);
    Ok(view_of(app, job, rows, moved, with_files))
}

/// Jobs for a list: one query for every job's files.
pub(crate) async fn job_views(app: &App, jobs: Vec<db::Job>, with_files: bool) -> Result<Vec<Job>> {
    let ids: Vec<_> = jobs.iter().map(|j| j.id).collect();
    let mut files = db::files_of_jobs(&app.db, &ids).await?;
    let mut moves = db::last_moves(&app.db, &ids).await?;
    Ok(jobs
        .into_iter()
        .map(|j| {
            let rows = files.remove(&j.id).unwrap_or_default();
            let moved = moves.remove(&j.id);
            view_of(app, j, rows, moved, with_files)
        })
        .collect())
}

fn view_of(
    app: &App,
    job: db::Job,
    rows: Vec<db::JobFile>,
    moved: Option<(Option<String>, Option<String>)>,
    with_files: bool,
) -> Job {
    let engine = app.session.engine();
    let mut measured_at = 0;
    let mut files = Vec::with_capacity(rows.len());
    // For a job written before its folder was kept.
    let rows_paths: Vec<String> = match &job.source.0 {
        Source::Files { folder: None, .. } => rows
            .iter()
            .map(|f| String::from_utf8_lossy(&f.remote).into_owned())
            .collect(),
        _ => Vec::new(),
    };
    let (mut total, mut done, mut rate) = (0u64, 0u64, 0u64);
    let music = rows.iter().any(|f| !app.jobs.optional(f));
    let mut finishable = false;
    for f in rows {
        let remote = RawStr(f.remote.clone().into());
        let live = engine.and_then(|e| e.download_view(&f.peer, &remote));
        let bytes = match (&live, f.state.as_str()) {
            (Some(v), _) => v.reading.bytes,
            (None, "completed") => f.size as u64,
            _ => 0,
        };
        if f.state != "skipped" {
            total += f.size as u64;
            done += bytes;
            rate += live.as_ref().map_or(0, |v| v.speed);
            measured_at = measured_at.max(live.as_ref().map_or(0, |v| v.reading.at));
        }
        finishable |= job.status == "downloading"
            && !(music && app.jobs.optional(&f))
            && live.as_ref().map_or(f.state.as_str(), |v| v.state) == "completed";
        if with_files {
            let name = remote.to_string_lossy();
            files.push(JobFile {
                path: crate::jobs::file_path(&f),
                name: name.rsplit('\\').next().unwrap_or(&name).to_string(),
                size: f.size as u64,
                bytes,
                bytes_per_sec: live.as_ref().map_or(0, |v| v.speed),
                measured_at: instant(live.as_ref().map_or(0, |v| v.reading.at)),
                place: live.as_ref().and_then(|v| v.place).filter(|p| *p > 0),
                state: live
                    .as_ref()
                    .map_or(f.state.clone(), |v| v.state.to_string()),
                error: live.and_then(|v| v.error).or(f.error),
            });
        }
    }
    // A fetch from a URL has no files to count until it is unpacked.
    if let Some((reading, size)) = app.jobs.fetched(job.id) {
        (done, total, rate, measured_at) = (reading.bytes, size, reading.speed, reading.at);
    }
    let (username, folder, host) = match &job.source.0 {
        Source::Soulseek {
            username, folder, ..
        } => (Some(username.clone()), Some(folder.clone()), None),
        Source::Files {
            username, folder, ..
        } => (
            Some(username.clone()),
            folder
                .clone()
                .or_else(|| crate::jobs::common_folder(rows_paths.iter().map(String::as_str))),
            None,
        ),
        Source::Url { url } => (None, None, Some(crate::jobs::host(url))),
    };
    let retry_at = job.retry_at.filter(|_| job.status == "waiting");
    let stage = app.jobs.stage(job.id);
    Job {
        id: job.id.to_string(),
        title: job.title,
        status: job.status,
        error: job.error,
        username,
        folder,
        held: app.jobs.held(job.id).map(str::to_string),
        host,
        alternates: job.alternates.0.len(),
        total_bytes: total,
        downloaded_bytes: done,
        bytes_per_sec: rate,
        measured_at: instant(measured_at),
        moved_because: moved.as_ref().and_then(|m| m.0.clone()),
        moved_from: moved.and_then(|m| m.1),
        finishable,
        files,
        candidates: job
            .candidates
            .map(|c| c.0.into_iter().map(Candidate::from).collect())
            .unwrap_or_default(),
        library_path: job.library_path,
        analysis: job.analysis.map(|a| a.0).unwrap_or_default(),
        import_log: job.import_log,
        as_is_blocker: job.as_is_blocker,
        retry_at,
        stage_since: stage.as_ref().map(|s| s.since),
        stage_until: stage.as_ref().and_then(|s| s.until),
        stage_done: stage.as_ref().and_then(|s| s.progress.map(|p| p.0)),
        stage_total: stage.as_ref().and_then(|s| s.progress.map(|p| p.1)),
        musicbrainz_requests: stage.as_ref().map(|s| s.mb_requests),
        musicbrainz_remaining: stage.as_ref().and_then(|s| s.mb_budget.map(|b| b.0)),
        musicbrainz_limit: stage.as_ref().and_then(|s| s.mb_budget.map(|b| b.1)),
        stage: stage.map(|s| s.label),
        created_at: job.created_at,
        updated_at: job.updated_at,
    }
}
/// A release the tagger considered: a MusicBrainz id, or `discogs:<number>`.
pub(crate) struct Candidate {
    pub release_id: String,
    /// The release's page on MusicBrainz or Discogs.
    pub url: String,
    pub title: String,
    pub artist: String,
    pub date: Option<String>,
    pub country: Option<String>,
    pub media: Option<String>,
    pub disambiguation: Option<String>,
    pub tracks: usize,
    /// 0 is a perfect match; the tagger applies matches below 0.04 itself.
    pub distance: f64,
    /// Release tracks with no file.
    pub missing: usize,
    /// Files with no release track.
    pub extra: usize,
}

impl From<sift::Candidate> for Candidate {
    fn from(c: sift::Candidate) -> Self {
        Self {
            url: crate::library::release_link(&c.id).1,
            release_id: c.id,
            title: c.title,
            artist: c.artist,
            date: c.date,
            country: c.country,
            media: c.media,
            disambiguation: c.disambiguation,
            tracks: c.tracks,
            distance: c.distance,
            missing: c.missing,
            extra: c.extra,
        }
    }
}
/// Why albums did not land cleanly over the last `days`, by cause, most
/// frequent first, each with up to `examples` of its most recent events.
pub(crate) async fn triage(app: &App, days: i64, examples: usize) -> Result<Vec<TriageCause>> {
    let since = chrono::Utc::now() - chrono::Duration::days(days.clamp(1, 365));
    let events = db::events_since(&app.db, since).await?;
    let mut by_cause: std::collections::BTreeMap<String, TriageCause> = Default::default();
    for e in events {
        let Some(cause) = e.cause.clone() else {
            continue;
        };
        let entry = by_cause
            .entry(cause.clone())
            .or_insert_with(|| TriageCause {
                cause,
                count: 0,
                examples: Vec::new(),
            });
        entry.count += 1;
        if entry.examples.len() < examples {
            entry.examples.push(TriageEvent {
                job_id: e.job_id.to_string(),
                title: e.title,
                at: e.at,
                version: e.version,
                outcome: e.outcome,
                detail: e.detail,
            });
        }
    }
    let mut causes: Vec<TriageCause> = by_cause.into_values().collect();
    causes.sort_by_key(|c| std::cmp::Reverse(c.count));
    Ok(causes)
}
/// What `markScam` did.
pub(crate) struct Scam {
    /// The peer now banned.
    pub(crate) peer: String,
    /// Every job taken off the peer, as each now stands.
    pub(crate) jobs: Vec<ScamJob>,
}

pub(crate) struct ScamJob {
    pub(crate) job: Job,
    /// The peer the album now downloads from, when another copy was found.
    pub(crate) moved_to: Option<String>,
    /// Why it was not moved, when it was not.
    pub(crate) reason: Option<String>,
}

pub(crate) async fn mark_scam(app: &App, id: Uuid) -> Result<Scam> {
    let job = db::job(&app.db, id)
        .await?
        .ok_or_else(|| anyhow::Error::msg("no such job"))?;
    let Some(peer) = crate::jobs::peer_of(&job).map(str::to_string) else {
        return Err(anyhow::Error::msg(
            "an album fetched from a URL has no peer to ban",
        ));
    };
    if matches!(job.status.as_str(), "importing" | "imported") {
        return Err(anyhow::Error::msg(format!(
            "job is {}; what it downloaded is being or has been filed, so bin the album from the library and ban {peer} instead",
            job.status
        )));
    }
    set_ban(app, &peer, true).await?;
    let mut jobs = Vec::new();
    for r in app.jobs.leave_peer(&peer, id).await? {
        if let Some(j) = db::job(&app.db, r.id).await? {
            jobs.push(ScamJob {
                job: job_view(app, j, false).await?,
                moved_to: r.to,
                reason: r.why,
            });
        }
    }
    Ok(Scam { peer, jobs })
}
