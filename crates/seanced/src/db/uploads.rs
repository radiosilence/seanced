//! What has been sent to others.

use rusqlite::params;

use super::{Db, Result, add_total, filter_words, now, ts, ts_from};

/// Completed uploads since a time.
/// Completed uploads since ?1, and of those, since ?2: counts and bytes.
pub(crate) const UPLOAD_TOTALS: &str = "SELECT COUNT(*), COALESCE(SUM(bytes), 0), \
         COALESCE(SUM(finished_at >= ?2), 0), COALESCE(SUM(CASE WHEN finished_at >= ?2 THEN bytes END), 0) \
         FROM uploads WHERE state = 'completed' AND finished_at >= ?1";

/// The latest finished uploads.
pub(crate) const RECENT_UPLOADS: &str = "SELECT username, filename, size, bytes, state, seconds, finished_at FROM uploads \
         WHERE NOT EXISTS (SELECT 1 FROM json_each(?2) w \
           WHERE instr(lower(username || ' ' || filename), w.value) = 0) \
         ORDER BY finished_at DESC LIMIT ?1";

#[derive(Clone)]
pub struct UploadRow {
    pub username: String,
    pub filename: String,
    pub size: i64,
    pub bytes: i64,
    pub state: String,
    pub seconds: Option<f64>,
    pub finished_at: chrono::DateTime<chrono::Utc>,
}

impl UploadRow {
    pub fn from_row(r: &rusqlite::Row<'_>) -> Result<Self> {
        Ok(Self {
            username: r.get("username")?,
            filename: r.get("filename")?,
            size: r.get("size")?,
            bytes: r.get("bytes")?,
            state: r.get("state")?,
            seconds: r.get("seconds")?,
            finished_at: ts_from(&r.get::<_, String>("finished_at")?)?,
        })
    }
}

/// A finished upload, with how long it was seen sending when known.
pub async fn record_upload(
    db: &Db,
    t: &slsk_engine::TransferView,
    seconds: Option<f64>,
) -> Result<()> {
    let (username, filename, size, bytes, state, error) = (
        t.username.clone(),
        t.filename.to_string_lossy(),
        t.size as i64,
        t.bytes as i64,
        t.state,
        t.error.clone(),
    );
    db.run(move |c| {
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.prepare_cached(
            "INSERT INTO uploads (username, filename, size, bytes, state, error, seconds) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![username, filename, size, bytes, state, error, seconds])?;
        add_total(&tx, "uploaded_bytes", bytes)?;
        add_total(&tx, &format!("uploads_{state}"), 1)?;
        if state == "completed" {
            tx.prepare_cached(concat!(
                "INSERT INTO served_users (username, first_served, last_served, uploads, bytes) \
                 VALUES (lower(?1), ",
                now!(),
                ", ",
                now!(),
                ", 1, ?2) \
                 ON CONFLICT (username) DO UPDATE SET last_served = ",
                now!(),
                ", \
                     uploads = served_users.uploads + 1, bytes = served_users.bytes + EXCLUDED.bytes"
            ))?
            .execute(params![username, bytes])?;
        }
        tx.commit()
    })
    .await
}

/// The newest `limit` uploads whose peer or file holds every one of `words`,
/// ignoring ASCII case. A substring has no index, so a filter matching few
/// uploads reads the whole history, which pruning keeps to weeks.
pub async fn recent_uploads(db: &Db, limit: i64, words: &str) -> Result<Vec<UploadRow>> {
    let words = filter_words(words);
    db.run(move |c| {
        c.prepare_cached(RECENT_UPLOADS)?
            .query_map(params![limit, words], UploadRow::from_row)?
            .collect()
    })
    .await
}

/// Completed uploads since `since`, and of those since `recent` (a later
/// time): how many, and how many bytes, in one pass.
pub async fn upload_totals(
    db: &Db,
    since: chrono::DateTime<chrono::Utc>,
    recent: chrono::DateTime<chrono::Utc>,
) -> Result<((i64, i64), (i64, i64))> {
    let (since, recent) = (ts(&since), ts(&recent));
    db.run(move |c| {
        c.prepare_cached(UPLOAD_TOTALS)?
            .query_row(params![since, recent], |r| {
                Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?)))
            })
    })
    .await
}

/// History older than `days` goes; it is for looking back weeks, not years.
pub async fn prune_uploads(db: &Db, days: i32) -> Result<u64> {
    let before = ts(&(chrono::Utc::now() - chrono::Duration::days(i64::from(days))));
    db.run(move |c| {
        Ok(c.execute(
            "DELETE FROM uploads WHERE finished_at < ?1",
            params![before],
        )? as u64)
    })
    .await
}
