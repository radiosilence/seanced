//! What has happened to jobs, as recorded.

use rusqlite::params;
use uuid::Uuid;

use super::{Db, Result, id_list, ts, ts_from};

/// Peers that stalled a download since a time.
pub(crate) const STALLED_PEERS: &str = "SELECT DISTINCT coalesce(e.peer, j.source->>'username') FROM job_events e \
         LEFT JOIN jobs j ON j.id = e.job_id \
         WHERE e.cause = 'stalled_peer' AND e.at > ?1 \
         AND coalesce(e.peer, j.source->>'username') IS NOT NULL";

/// Events with a cause, newest first.
pub(crate) const EVENTS_SINCE: &str = "SELECT job_id, title, at, version, outcome, cause, detail, peer FROM job_events \
         WHERE cause IS NOT NULL AND at >= ?1 ORDER BY at DESC";

/// One job's events, oldest first. `at` has millisecond resolution, so two
/// outcomes recorded together (a fallback and the failure after it) are
/// kept in the order they were written.
pub(crate) const JOB_EVENTS: &str = "SELECT job_id, title, at, version, outcome, cause, detail, peer FROM job_events \
         WHERE job_id = ?1 ORDER BY at, id";

/// Each job's moves to another source, newest first.
pub(crate) const LAST_MOVES: &str = "SELECT job_id, cause, peer FROM job_events \
         WHERE job_id IN (SELECT unhex(value) FROM json_each(?1)) AND outcome = 'fallback' ORDER BY job_id, at DESC";

/// Append an outcome to the job's history, in `job_events`.
pub async fn record_event(
    db: &Db,
    job_id: Uuid,
    title: &str,
    peer: Option<&str>,
    outcome: &str,
    cause: Option<&str>,
    detail: Option<&str>,
) -> Result<()> {
    let (title, peer, outcome, cause, detail) = (
        title.to_string(),
        peer.map(str::to_string),
        outcome.to_string(),
        cause.map(str::to_string),
        detail.map(str::to_string),
    );
    db.run(move |c| {
        c.prepare_cached(
            "INSERT INTO job_events (job_id, title, version, outcome, cause, detail, peer) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            job_id,
            title,
            crate::VERSION,
            outcome,
            cause,
            detail,
            peer
        ])?;
        Ok(())
    })
    .await
}

#[derive(Debug, Clone)]
pub struct JobEvent {
    pub job_id: Uuid,
    pub title: String,
    pub at: chrono::DateTime<chrono::Utc>,
    pub version: String,
    pub outcome: String,
    pub cause: Option<String>,
    pub detail: Option<String>,
    /// The peer, or for a fetch from a URL its host, the job was using when
    /// the outcome happened: for a fallback, the source it left.
    pub peer: Option<String>,
}

impl JobEvent {
    pub fn from_row(r: &rusqlite::Row<'_>) -> Result<Self> {
        Ok(Self {
            job_id: r.get("job_id")?,
            title: r.get("title")?,
            at: ts_from(&r.get::<_, String>("at")?)?,
            version: r.get("version")?,
            outcome: r.get("outcome")?,
            cause: r.get("cause")?,
            detail: r.get("detail")?,
            peer: r.get("peer")?,
        })
    }
}

/// Everything recorded about one job. It outlives the job, so a removed
/// job's history can still be read.
pub async fn job_events(db: &Db, job_id: Uuid) -> Result<Vec<JobEvent>> {
    db.run(move |c| {
        c.prepare_cached(JOB_EVENTS)?
            .query_map(params![job_id], JobEvent::from_row)?
            .collect()
    })
    .await
}

/// Events with a cause since `since`, newest first.
pub async fn events_since(db: &Db, since: chrono::DateTime<chrono::Utc>) -> Result<Vec<JobEvent>> {
    let since = ts(&since);
    db.run(move |c| {
        c.prepare_cached(EVENTS_SINCE)?
            .query_map(params![since], JobEvent::from_row)?
            .collect()
    })
    .await
}

/// Every event ever recorded, by outcome and cause: monotonic, so it serves
/// as a counter.
pub async fn event_counts(db: &Db) -> Result<Vec<(String, Option<String>, i64)>> {
    db.run(|c| {
        c.prepare_cached("SELECT outcome, cause, count(*) FROM job_events GROUP BY 1, 2")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    })
    .await
}

/// Peers that stalled a download in the last day. Events from before the
/// peer was recorded name it through their job's source.
pub async fn stalled_peers(db: &Db) -> Result<Vec<String>> {
    let since = ts(&(chrono::Utc::now() - chrono::Duration::days(1)));
    db.run(move |c| {
        c.prepare_cached(STALLED_PEERS)?
            .query_map(params![since], |r| r.get(0))?
            .collect()
    })
    .await
}

/// For each of `ids` that has moved to another source, why it last did and
/// the peer it left.
pub async fn last_moves(
    db: &Db,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, (Option<String>, Option<String>)>> {
    if ids.is_empty() {
        return Ok(Default::default());
    }
    let ids = id_list(ids);
    db.run(move |c| {
        let mut out = std::collections::HashMap::new();
        let mut stmt = c.prepare_cached(LAST_MOVES)?;
        let rows = stmt.query_map([ids], |r| Ok((r.get::<_, Uuid>(0)?, r.get(1)?, r.get(2)?)))?;
        for row in rows {
            let (id, cause, peer) = row?;
            out.entry(id).or_insert((cause, peer));
        }
        Ok(out)
    })
    .await
}
