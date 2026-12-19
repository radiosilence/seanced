use crate::jobs::views::{
    Candidate, Job, JobFile, Scam, ScamJob, Transfer, TriageCause, TriageEvent,
};
use crate::social::bans::BanPattern;
use async_graphql::{ID, Object};
#[Object]
impl Transfer {
    async fn id(&self) -> ID {
        ID(self.id.clone())
    }
    async fn username(&self) -> &String {
        &self.username
    }
    async fn filename(&self) -> &String {
        &self.filename
    }
    async fn size(&self) -> &u64 {
        &self.size
    }
    /// Bytes moved, as last measured.
    async fn bytes(&self) -> &u64 {
        &self.bytes
    }
    /// Bytes per second, as last measured.
    async fn speed(&self) -> &u64 {
        &self.speed
    }
    /// When `bytes` and `speed` were measured. The same until either
    /// changes, so a client drawing progress between measurements can tell a
    /// new one from the last.
    async fn measured_at(&self) -> &chrono::DateTime<chrono::Utc> {
        &self.measured_at
    }
    async fn state(&self) -> &String {
        &self.state
    }
    /// Position in the uploader's queue, when they have said.
    async fn place(&self) -> &Option<u32> {
        &self.place
    }
    async fn error(&self) -> &Option<String> {
        &self.error
    }
}
#[Object]
impl JobFile {
    async fn name(&self) -> &String {
        &self.name
    }
    /// The file's path within the album, which `skipJobFiles` takes.
    async fn path(&self) -> &String {
        &self.path
    }
    async fn size(&self) -> &u64 {
        &self.size
    }
    /// Bytes arrived, as last measured.
    async fn bytes(&self) -> &u64 {
        &self.bytes
    }
    /// Bytes a second, as last measured, while it transfers.
    async fn bytes_per_sec(&self) -> &u64 {
        &self.bytes_per_sec
    }
    /// When `bytes` and `bytes_per_sec` were measured; the same until either
    /// changes.
    async fn measured_at(&self) -> &chrono::DateTime<chrono::Utc> {
        &self.measured_at
    }
    /// Its place in the peer's upload queue, while it waits there.
    async fn place(&self) -> &Option<u32> {
        &self.place
    }
    async fn state(&self) -> &String {
        &self.state
    }
    async fn error(&self) -> &Option<String> {
        &self.error
    }
}
#[Object]
impl TriageCause {
    /// peer_failed, peer_queue_full, url_failed, stalled_peer, corrupt_copy, no_audio, requested, untagged, no_candidates,
    /// incomplete, extra_files, weak_match, lossy_source, upsampled,
    /// mb_unavailable, discogs_unavailable or import_error.
    async fn cause(&self) -> &String {
        &self.cause
    }
    async fn count(&self) -> &usize {
        &self.count
    }
    async fn examples(&self) -> &Vec<TriageEvent> {
        &self.examples
    }
}
#[Object]
impl TriageEvent {
    /// The job, if it still exists; its history outlives it.
    async fn job_id(&self) -> ID {
        ID(self.job_id.clone())
    }
    async fn title(&self) -> &String {
        &self.title
    }
    async fn at(&self) -> &chrono::DateTime<chrono::Utc> {
        &self.at
    }
    /// The release that produced this outcome.
    async fn version(&self) -> &String {
        &self.version
    }
    async fn outcome(&self) -> &String {
        &self.outcome
    }
    async fn detail(&self) -> &Option<String> {
        &self.detail
    }
}
#[Object]
impl Job {
    async fn id(&self) -> ID {
        ID(self.id.clone())
    }
    async fn title(&self) -> &String {
        &self.title
    }
    /// downloading, importing, waiting (the import is put off until MusicBrainz
    /// or Discogs answers again; `error` says which), imported, review (the
    /// tagger could not choose a release), suspect (the audio looks
    /// transcoded), failed, cancelled, or removing (on its way out after
    /// `removeJob`).
    async fn status(&self) -> &String {
        &self.status
    }
    async fn error(&self) -> &Option<String> {
        &self.error
    }
    async fn username(&self) -> &Option<String> {
        &self.username
    }
    /// The folder on the peer it is fetched from: the album's, for one
    /// downloaded from a browse; null for a fetch from a URL, and for files
    /// picked from more than one folder.
    async fn folder(&self) -> &Option<String> {
        &self.folder
    }
    /// For a downloading job asking nothing of its peer yet, why: as much
    /// of ours as the per-peer limits allow is already with that peer, or
    /// the peer refused files for a full queue and is asked again once what
    /// it is sending has arrived.
    async fn held(&self) -> &Option<String> {
        &self.held
    }
    /// For a job started by `importUrl`, the host its file comes from. The
    /// URL itself is not given back: download links carry access tokens.
    async fn host(&self) -> &Option<String> {
        &self.host
    }
    /// Other sources that matched the same request, tried if this one fails;
    /// `nextSource` moves to the next one on request.
    async fn alternates(&self) -> &usize {
        &self.alternates
    }
    async fn total_bytes(&self) -> &u64 {
        &self.total_bytes
    }
    async fn downloaded_bytes(&self) -> &u64 {
        &self.downloaded_bytes
    }
    /// Bytes a second across its files, as last measured.
    async fn bytes_per_sec(&self) -> &u64 {
        &self.bytes_per_sec
    }
    /// When `downloaded_bytes` and `bytes_per_sec` were measured: the latest
    /// of its files' measurements, so the same until one changes, for a
    /// client drawing progress between them.
    async fn measured_at(&self) -> &chrono::DateTime<chrono::Utc> {
        &self.measured_at
    }
    /// Why it last moved to another source (peer_failed, peer_queue_full,
    /// stalled_peer, corrupt_copy, requested, …) and the peer it left; null
    /// if it never moved.
    async fn moved_because(&self) -> &Option<String> {
        &self.moved_because
    }
    async fn moved_from(&self) -> &Option<String> {
        &self.moved_from
    }
    /// For a downloading job: some of its music has arrived, so
    /// `finishDownload` would import it.
    async fn finishable(&self) -> &bool {
        &self.finishable
    }
    async fn files(&self) -> &Vec<JobFile> {
        &self.files
    }
    /// For a job in review, or waiting on MusicBrainz when Discogs has
    /// releases close but not close enough to apply: releases to choose
    /// from. Resolve with `resolveJob(id, releaseId)`.
    async fn candidates(&self) -> &Vec<Candidate> {
        &self.candidates
    }
    async fn library_path(&self) -> &Option<String> {
        &self.library_path
    }
    /// Per-track spectral analysis, taken before import. A job held as
    /// `suspect` failed it; `approveJob` imports it anyway.
    async fn analysis(&self) -> &Vec<crate::analysis::TrackAnalysis> {
        &self.analysis
    }
    async fn import_log(&self) -> &Option<String> {
        &self.import_log
    }
    /// For a job in review: why `importAsIs` would be refused, or empty when
    /// it would be accepted; null when not yet checked.
    async fn as_is_blocker(&self) -> &Option<String> {
        &self.as_is_blocker
    }
    /// For a waiting job, when its import is tried again.
    async fn retry_at(&self) -> &Option<chrono::DateTime<chrono::Utc>> {
        &self.retry_at
    }
    /// While importing, what the import is doing now: "checking the audio",
    /// "searching MusicBrainz", "waiting on MusicBrainz (HTTP 503)",
    /// "writing tags", "moving into the library" and so on.
    async fn stage(&self) -> &Option<String> {
        &self.stage
    }
    /// When the current stage began, to tell a slow step from a stuck one.
    async fn stage_since(&self) -> &Option<chrono::DateTime<chrono::Utc>> {
        &self.stage_since
    }
    /// When a wait the stage is ends.
    async fn stage_until(&self) -> &Option<chrono::DateTime<chrono::Utc>> {
        &self.stage_until
    }
    /// Bytes of the stage's work done and in all, when it is counted (the
    /// spectral check).
    async fn stage_done(&self) -> &Option<u64> {
        &self.stage_done
    }
    async fn stage_total(&self) -> &Option<u64> {
        &self.stage_total
    }
    /// MusicBrainz requests made since this import began, retries included.
    async fn musicbrainz_requests(&self) -> &Option<u64> {
        &self.musicbrainz_requests
    }
    /// MusicBrainz's rate-limit budget, remaining and in all, as the service
    /// last reported it.
    async fn musicbrainz_remaining(&self) -> &Option<u64> {
        &self.musicbrainz_remaining
    }
    async fn musicbrainz_limit(&self) -> &Option<u64> {
        &self.musicbrainz_limit
    }
    async fn created_at(&self) -> &chrono::DateTime<chrono::Utc> {
        &self.created_at
    }
    async fn updated_at(&self) -> &chrono::DateTime<chrono::Utc> {
        &self.updated_at
    }
}
#[Object]
impl Candidate {
    async fn release_id(&self) -> &String {
        &self.release_id
    }
    /// The release's page on MusicBrainz or Discogs.
    async fn url(&self) -> &String {
        &self.url
    }
    async fn title(&self) -> &String {
        &self.title
    }
    async fn artist(&self) -> &String {
        &self.artist
    }
    async fn date(&self) -> &Option<String> {
        &self.date
    }
    async fn country(&self) -> &Option<String> {
        &self.country
    }
    async fn media(&self) -> &Option<String> {
        &self.media
    }
    async fn disambiguation(&self) -> &Option<String> {
        &self.disambiguation
    }
    async fn tracks(&self) -> &usize {
        &self.tracks
    }
    /// 0 is a perfect match; the tagger applies matches below 0.04 itself.
    async fn distance(&self) -> &f64 {
        &self.distance
    }
    /// Release tracks with no file.
    async fn missing(&self) -> &usize {
        &self.missing
    }
    /// Files with no release track.
    async fn extra(&self) -> &usize {
        &self.extra
    }
}
#[Object]
impl Scam {
    /// The peer now banned.
    async fn peer(&self) -> &String {
        &self.peer
    }
    /// Every job taken off the peer, as each now stands.
    async fn jobs(&self) -> &Vec<ScamJob> {
        &self.jobs
    }
}
#[Object]
impl ScamJob {
    async fn job(&self) -> &Job {
        &self.job
    }
    /// The peer the album now downloads from, when another copy was found.
    async fn moved_to(&self) -> &Option<String> {
        &self.moved_to
    }
    /// Why it was not moved, when it was not.
    async fn reason(&self) -> &Option<String> {
        &self.reason
    }
}
#[Object]
impl BanPattern {
    async fn pattern(&self) -> &String {
        &self.pattern
    }
    /// Set by the deployment (`BAN_PATTERNS`), so `unbanPattern` cannot
    /// remove it.
    async fn configured(&self) -> &bool {
        &self.configured
    }
}
