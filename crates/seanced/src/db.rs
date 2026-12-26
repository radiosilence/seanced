//! SQLite: accounts, jobs, bans, messages and the rest of what must survive a
//! restart. Transfer progress is not here: it lives in the engine's memory and
//! is read from there.
//!
//! One file in the state directory, reached through a pool of rusqlite
//! connections as koan and sift reach theirs. rusqlite blocks, so every
//! statement runs on tokio's blocking pool through [`Db::run`] and never
//! occupies an async worker. WAL lets reads run beside a write; writers wait
//! on one another through `busy_timeout`, and a transaction that writes opens
//! with `BEGIN IMMEDIATE` so it waits for the lock up front instead of failing
//! when it tries to upgrade a read.
//!
//! Encodings are fixed by the rows already stored: UUIDs as 16-byte blobs
//! (rusqlite's `uuid` feature), timestamps as RFC 3339 text with a `T`, which
//! is what the schema's `strftime` defaults write and what [`ts`] produces,
//! and JSON as text through [`Json`]. rusqlite's own chrono encoding uses a
//! space instead of the `T`, which would sort and compare wrongly against the
//! stored values, so timestamps are bound with [`ts`] and read with
//! [`ts_from`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, ValueRef};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod events;
mod library_queue;
mod notices;
mod search_tabs;
mod uploads;

pub use events::*;
pub use library_queue::*;
pub use notices::*;
pub use rusqlite::Result;
pub use search_tabs::*;
pub use uploads::*;

/// One file's state, before it changes.
pub(crate) const FILE_STATE: &str =
    "SELECT state, size FROM job_files WHERE job_id = ?1 AND peer = ?2 AND remote = ?3";

/// The files of several jobs, named by `id_list`.
pub(crate) const FILES_OF_JOBS: &str = "SELECT * FROM job_files WHERE job_id IN (SELECT unhex(value) FROM json_each(?1)) \
         ORDER BY job_id, subdir, remote";

/// One job's files.
pub(crate) const JOB_FILES: &str =
    "SELECT * FROM job_files WHERE job_id = ?1 ORDER BY subdir, remote";

/// A grab for the same query in the last day, unless it failed.
pub(crate) const LIVE_GRAB: &str = "SELECT * FROM jobs WHERE lower(title) = lower(?1) AND status <> 'failed' \
         AND created_at > ?2 ORDER BY created_at DESC LIMIT 1";

/// Newest first. Two statements rather than `?1 IS NULL OR status = ?1`,
/// which no index can answer.
const JOB_OF_SOURCE: &str = "SELECT * FROM jobs \
     WHERE json_extract(source, '$.username') = ?1 AND json_extract(source, '$.folder') = ?2 \
       AND (?4 IS NULL OR id != ?4) \
       AND NOT coalesce(json_extract(source, '$.picked'), 0) \
       AND (status IN ('downloading', 'importing', 'waiting', 'review', 'suspect') \
            OR (?5 AND status = 'imported' AND updated_at > ?3)) \
     ORDER BY created_at DESC LIMIT 1";
pub(crate) const JOB: &str = "SELECT * FROM jobs WHERE id = ?1";
pub(crate) const JOBS: &str = "SELECT * FROM jobs ORDER BY created_at DESC LIMIT ?1";
pub(crate) const JOBS_OF_STATUS: &str =
    "SELECT * FROM jobs WHERE status = ?1 ORDER BY created_at DESC LIMIT ?2";

/// Jobs still in hand, newest first: everything but those that landed or
/// were cancelled. The condition is the `jobs_active` index's, word for
/// word, which is what lets SQLite use it.
pub(crate) const ACTIVE_JOBS: &str = "SELECT * FROM jobs WHERE status NOT IN ('imported', 'cancelled') \
         ORDER BY created_at DESC LIMIT ?1";
/// Jobs that landed or were cancelled, newest first.
/// Only what their one line shows: the list is read every second while it
/// is open, and the JSON columns of a few hundred jobs are most of a row.
pub(crate) const SETTLED_JOBS: &str = "SELECT id, title, status, library_path FROM jobs \
         WHERE status IN ('imported', 'cancelled') AND NOT EXISTS (SELECT 1 FROM json_each(?2) w \
           WHERE instr(lower(title || ' ' || coalesce(library_path, '')), w.value) = 0) \
         ORDER BY created_at DESC LIMIT ?1";

/// A filter's words as the JSON array the list queries match against.
/// SQLite's `lower` folds ASCII alone, so the words are folded the same way.
fn filter_words(words: &str) -> String {
    let words: Vec<String> = words
        .split_whitespace()
        .map(|w| w.to_ascii_lowercase())
        .collect();
    serde_json::to_string(&words).unwrap_or_else(|_| "[]".into())
}

/// The current time as the schema stores it, for use inside SQL.
macro_rules! now {
    () => {
        "strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now')"
    };
}
pub(crate) use now;

/// Migrations in order; `PRAGMA user_version` counts those applied.
const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_active_jobs.sql"),
    include_str!("../migrations/0003_import_how.sql"),
    include_str!("../migrations/0004_profiles.sql"),
    include_str!("../migrations/0005_end_sessions.sql"),
    include_str!("../migrations/0006_waiting.sql"),
    include_str!("../migrations/0007_search_tabs.sql"),
    include_str!("../migrations/0008_search_tab_ids.sql"),
    include_str!("../migrations/0009_retry_at.sql"),
    include_str!("../migrations/0010_share_activity.sql"),
    include_str!("../migrations/0011_activity_rollups.sql"),
    include_str!("../migrations/0012_library_queue.sql"),
    include_str!("../migrations/0013_ban_patterns.sql"),
    include_str!("../migrations/0014_notices.sql"),
];

/// How many idle connections to keep. More than the concurrency the service
/// reaches, so the steady state never opens one; a burst past it closes the
/// extras when they come back.
const KEEP_IDLE: usize = 8;

#[derive(Clone)]
pub struct Db(Arc<Pool>);

struct Pool {
    path: PathBuf,
    idle: parking_lot::Mutex<Vec<Connection>>,
    #[cfg(all(test, unix))]
    asked: Arc<parking_lot::Mutex<Vec<Asked>>>,
}

/// A statement as it was run, for tests of what something costs.
#[cfg(all(test, unix))]
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub sql: String,
    /// The same with its values in it.
    pub with: String,
}

impl Pool {
    /// Has `conn` tell of what it writes and, in a test, keep what it is asked.
    fn watch(&self, conn: &mut Connection) -> Result<()> {
        #[cfg(all(test, unix))]
        {
            use rusqlite::trace::{TraceEvent, TraceEventCodes};
            let asked = self.asked.clone();
            let keep = move |event: TraceEvent<'_>| {
                // A trigger's own statements are told of as comments.
                if let TraceEvent::Stmt(statement, text) = event
                    && !text.starts_with("--")
                {
                    asked.lock().push(Asked {
                        sql: statement.sql().into_owned(),
                        with: statement.expanded_sql().unwrap_or_default(),
                    });
                }
            };
            conn.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(keep))?;
        }
        crate::live::note_writes(conn)
    }
}

impl Db {
    /// Open (or create) the database at `path` and bring its schema up to
    /// date.
    pub async fn open(path: &Path) -> anyhow::Result<Self> {
        let path = path.to_path_buf();
        let db = tokio::task::spawn_blocking(move || -> anyhow::Result<Self> {
            let mut conn = Connection::open(&path)?;
            configure(&conn)?;
            conn.pragma_update(None, "journal_mode", "WAL")?;
            migrate(&mut conn)?;
            optimize(&conn);
            let pool = Pool {
                path,
                idle: Default::default(),
                #[cfg(all(test, unix))]
                asked: Default::default(),
            };
            pool.watch(&mut conn)?;
            pool.idle.lock().push(conn);
            Ok(Self(Arc::new(pool)))
        })
        .await??;
        Ok(db)
    }

    /// A fresh database in a temporary file, for tests: a file rather than
    /// `:memory:` so every pooled connection sees the same data.
    #[cfg(test)]
    pub async fn memory() -> Self {
        let path = std::env::temp_dir().join(format!("slsk-test-{}.db", Uuid::new_v4()));
        Self::open(&path).await.expect("test database")
    }

    /// What has been asked since this was last called.
    #[cfg(all(test, unix))]
    pub fn asked(&self) -> Vec<Asked> {
        std::mem::take(&mut self.0.asked.lock())
    }

    /// Run `f` on a pooled connection, on the blocking pool.
    pub async fn run<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let pool = self.0.clone();
        match tokio::task::spawn_blocking(move || {
            let mut conn = match pool.idle.lock().pop() {
                Some(c) => c,
                None => {
                    let mut c = Connection::open(&pool.path)?;
                    configure(&c)?;
                    pool.watch(&mut c)?;
                    c
                }
            };
            let out = f(&mut conn);
            crate::live::announce();
            let mut idle = pool.idle.lock();
            if idle.len() < KEEP_IDLE {
                idle.push(conn);
            }
            out
        })
        .await
        {
            Ok(r) => r,
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        }
    }

    /// Refresh the planner's statistics where they have drifted. Bounded, so
    /// it costs milliseconds; without statistics SQLite can pick an index that
    /// only supplies the ordering and read the whole table.
    pub async fn optimize(&self) {
        let _ = self
            .run(|c| {
                optimize(c);
                Ok(())
            })
            .await;
    }
}

/// Settings every connection needs; WAL is a property of the file and is set
/// once, at open.
fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch(
        "PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY;",
    )
}

fn optimize(conn: &Connection) {
    if let Err(e) = conn.execute_batch("PRAGMA analysis_limit = 400; PRAGMA optimize = 0x10002;") {
        tracing::warn!(error = %e, "database optimize failed");
    }
}

/// Apply the migrations `user_version` says are missing. A database created
/// while the service used sqlx records its migrations in `_sqlx_migrations`
/// instead, and those count as applied.
fn migrate(conn: &mut Connection) -> Result<()> {
    let mut applied: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if applied == 0 {
        let legacy: Option<i64> = conn
            .query_row(
                "SELECT max(version) FROM _sqlx_migrations WHERE success",
                [],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or(None)
            .flatten();
        applied = legacy.unwrap_or(0);
    }
    let applied = usize::try_from(applied).unwrap_or(0);
    if applied > MIGRATIONS.len() {
        return newer_schema(applied);
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(applied) {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    conn.pragma_update(None, "user_version", MIGRATIONS.len() as i64)
}

/// A database migrated by a newer build: refuse it rather than run against a
/// schema this one does not know.
fn newer_schema(found: usize) -> Result<()> {
    Err(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_MISMATCH),
        Some(format!(
            "database schema version {found} is newer than this build's {}",
            MIGRATIONS.len()
        )),
    ))
}

/// A timestamp as the schema stores it, for binding.
pub fn ts(t: &chrono::DateTime<chrono::Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false)
}

/// A stored timestamp, read back.
pub fn ts_from(s: &str) -> Result<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|t| t.with_timezone(&chrono::Utc))
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        })
}

/// A JSON column, read and written through serde.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Json<T>(pub T);

impl<T: Serialize> ToSql for Json<T> {
    fn to_sql(&self, a: Assign) -> Result<()> {
        serde_json::to_string(&self.0)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?
            .into_sql(a)
    }
}

impl<T: serde::de::DeserializeOwned> FromSql for Json<T> {
    fn column_result(v: ValueRef<'_>) -> FromSqlResult<Self> {
        let bytes = match v {
            ValueRef::Text(b) | ValueRef::Blob(b) => b,
            _ => return Err(FromSqlError::InvalidType),
        };
        serde_json::from_slice(bytes)
            .map(Json)
            .map_err(FromSqlError::other)
    }
}

/// `ids` as a parameter for `IN (SELECT unhex(value) FROM json_each(?))`:
/// one statement for any number of ids, so it is prepared once.
pub fn id_list(ids: &[Uuid]) -> String {
    serde_json::to_string(
        &ids.iter()
            .map(|i| i.simple().to_string())
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| "[]".into())
}

pub async fn active_account(db: &Db) -> Result<Option<(String, String)>> {
    db.run(|c| {
        c.query_row(
            "SELECT username, sealed_password FROM accounts WHERE active",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
    })
    .await
}

pub async fn save_account(db: &Db, username: &str, sealed: &str) -> Result<()> {
    let (username, sealed) = (username.to_string(), sealed.to_string());
    db.run(move |c| {
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE accounts SET active = FALSE WHERE active AND username <> ?1",
            params![username],
        )?;
        tx.execute(
            concat!("INSERT INTO accounts (username, sealed_password, active) VALUES (?1, ?2, TRUE)
         ON CONFLICT (username) DO UPDATE SET sealed_password = EXCLUDED.sealed_password, active = TRUE, updated_at = ", now!(), ""),
            params![username, sealed],
        )?;
        tx.commit()
    })
    .await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// A folder on a peer. `folder` is the peer's path, lossily decoded for
    /// display; `folder_raw` is the bytes to request it with.
    Soulseek {
        username: String,
        folder: String,
        folder_raw: Vec<u8>,
    },
    /// Files picked individually, and the folder they were picked from:
    /// the album's on the peer, for a browsed album, or the one folder
    /// holding them all. Absent in rows written before it was kept, and for
    /// files from more than one folder.
    Files {
        username: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        /// Some of the folder's files, ticked one by one, rather than all.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        picked: bool,
    },
    /// A file fetched over HTTP: an album as a zip, or a single track.
    Url { url: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Alternate {
    pub username: String,
    pub folder: String,
    pub folder_raw: Vec<u8>,
    /// What the search found in it, `(remote path, size)`: used when the peer
    /// will not list the folder, as for the first choice. Empty in rows
    /// written before it was kept.
    #[serde(default)]
    pub files: Vec<(Vec<u8>, u64)>,
}

impl From<crate::folders::Folder> for Alternate {
    fn from(f: crate::folders::Folder) -> Self {
        Self {
            files: f
                .files
                .iter()
                .map(|x| (x.remote.as_bytes().to_vec(), x.size))
                .collect(),
            username: f.username,
            folder: f.path,
            folder_raw: f.remote_path.as_bytes().to_vec(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: Uuid,
    pub account: String,
    pub title: String,
    pub source: Json<Source>,
    pub alternates: Json<Vec<Alternate>>,
    pub status: String,
    pub error: Option<String>,
    pub import_log: Option<String>,
    pub candidates: Option<Json<Vec<sift::Candidate>>>,
    pub library_path: Option<String>,
    pub analysis: Option<Json<Vec<crate::analysis::TrackAnalysis>>>,
    pub approved: bool,
    pub as_is_blocker: Option<String>,
    /// Fetched to replace a copy already filed; see `grab(refetch)`.
    pub replaces: bool,
    /// How its latest import was asked to decide the album.
    /// `None` for one written by a build whose `How` no longer reads.
    pub import_how: Option<crate::jobs::How>,
    /// Times its import has been put off for a metadata service in a row.
    pub defer_tries: u32,
    /// For a `waiting` job, when its import is tried again.
    pub retry_at: Option<chrono::DateTime<chrono::Utc>>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

impl Job {
    /// A new job, downloading from `source`.
    pub fn new(account: String, title: String, source: Source, alternates: Vec<Alternate>) -> Self {
        let now = chrono::Utc::now();
        Self {
            id: Uuid::new_v4(),
            account,
            title,
            source: Json(source),
            alternates: Json(alternates),
            status: "downloading".into(),
            error: None,
            import_log: None,
            candidates: None,
            library_path: None,
            analysis: None,
            approved: false,
            as_is_blocker: None,
            replaces: false,
            import_how: None,
            defer_tries: 0,
            retry_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn from_row(r: &rusqlite::Row<'_>) -> Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            account: r.get("account")?,
            title: r.get("title")?,
            source: r.get("source")?,
            alternates: r.get("alternates")?,
            status: r.get("status")?,
            error: r.get("error")?,
            import_log: r.get("import_log")?,
            candidates: r.get("candidates")?,
            library_path: r.get("library_path")?,
            analysis: r.get("analysis")?,
            approved: r.get("approved")?,
            as_is_blocker: r.get("as_is_blocker")?,
            replaces: r.get("replaces")?,
            import_how: r
                .get::<_, Option<String>>("import_how")?
                .and_then(|s| match serde_json::from_str(&s) {
                    Ok(how) => Some(how),
                    Err(e) => {
                        tracing::warn!(error = %e, "a job's import decision no longer reads; matching afresh");
                        None
                    }
                }),
            defer_tries: r.get("defer_tries")?,
            retry_at: r
                .get::<_, Option<String>>("retry_at")?
                .map(|t| ts_from(&t))
                .transpose()?,
            created_at: ts_from(&r.get::<_, String>("created_at")?)?,
            updated_at: ts_from(&r.get::<_, String>("updated_at")?)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct JobFile {
    pub job_id: Uuid,
    pub peer: String,
    pub remote: Vec<u8>,
    pub size: i64,
    pub subdir: String,
    pub state: String,
    pub error: Option<String>,
}

impl JobFile {
    pub fn from_row(r: &rusqlite::Row<'_>) -> Result<Self> {
        Ok(Self {
            job_id: r.get("job_id")?,
            peer: r.get("peer")?,
            remote: r.get("remote")?,
            size: r.get("size")?,
            subdir: r.get("subdir")?,
            state: r.get("state")?,
            error: r.get("error")?,
        })
    }
}

fn insert_files(c: &Connection, files: &[JobFile]) -> Result<()> {
    let mut s = c.prepare_cached(
        "INSERT INTO job_files (job_id, peer, remote, size, subdir) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for f in files {
        s.execute(params![f.job_id, f.peer, f.remote, f.size, f.subdir])?;
    }
    Ok(())
}

pub async fn insert_job(db: &Db, job: &Job, files: &[JobFile]) -> Result<()> {
    let (job, files) = (job.clone(), files.to_vec());
    db.run(move |c| {
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO jobs (id, account, title, source, alternates, status) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![job.id, job.account, job.title, job.source, job.alternates, job.status],
        )?;
        insert_files(&tx, &files)?;
        tx.commit()
    })
    .await
}

pub async fn set_replaces(db: &Db, id: Uuid) -> Result<()> {
    db.run(move |c| {
        c.execute("UPDATE jobs SET replaces = true WHERE id = ?1", params![id])?;
        Ok(())
    })
    .await
}

/// Move the job onto another source and download it, unless it was
/// cancelled, removed or imported meanwhile. Whether it moved.
pub async fn replace_files(
    db: &Db,
    job: Uuid,
    source: &Source,
    alternates: &[Alternate],
    files: &[JobFile],
) -> Result<bool> {
    let (source, alternates, files) = (source.clone(), alternates.to_vec(), files.to_vec());
    db.run(move |c| {
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let moved = tx.execute(
            concat!("UPDATE jobs SET source = ?2, alternates = ?3, status = 'downloading', error = NULL, updated_at = ", now!(),
                " WHERE id = ?1 AND status IN ('downloading', 'review', 'suspect', 'failed')"),
            params![job, Json(&source), Json(&alternates)],
        )? > 0;
        if !moved {
            return Ok(false);
        }
        tx.execute("DELETE FROM job_files WHERE job_id = ?1", params![job])?;
        insert_files(&tx, &files)?;
        tx.commit()?;
        Ok(true)
    })
    .await
}

pub async fn jobs(db: &Db, status: Option<&str>, limit: i64) -> Result<Vec<Job>> {
    let status = status.map(str::to_string);
    db.run(move |c| match status {
        Some(status) => c
            .prepare_cached(JOBS_OF_STATUS)?
            .query_map(params![status, limit], Job::from_row)?
            .collect(),
        None => c
            .prepare_cached(JOBS)?
            .query_map(params![limit], Job::from_row)?
            .collect(),
    })
    .await
}

/// The newest `limit` jobs still in hand, and the newest `limit` of those
/// that landed or were cancelled.
/// The newest `limit` jobs still in hand.
pub async fn active_jobs(db: &Db, limit: i64) -> Result<Vec<Job>> {
    db.run(move |c| {
        c.prepare_cached(ACTIVE_JOBS)?
            .query_map(params![limit], Job::from_row)?
            .collect()
    })
    .await
}

/// A job that landed or was cancelled, as far as its line in the list goes.
#[derive(Debug, Clone, PartialEq)]
pub struct SettledJob {
    pub id: Uuid,
    pub title: String,
    pub status: String,
    pub library_path: Option<String>,
}

/// The newest `limit` jobs that landed or were cancelled.
/// The newest `limit` jobs imported or cancelled whose title or library
/// path holds every one of `words`, ignoring ASCII case. A substring has
/// no index, so a filter matching few jobs reads them all.
pub async fn settled_jobs(db: &Db, limit: i64, words: &str) -> Result<Vec<SettledJob>> {
    let words = filter_words(words);
    db.run(move |c| {
        c.prepare_cached(SETTLED_JOBS)?
            .query_map(params![limit, words], |r| {
                Ok(SettledJob {
                    id: r.get("id")?,
                    title: r.get("title")?,
                    status: r.get("status")?,
                    library_path: r.get("library_path")?,
                })
            })?
            .collect()
    })
    .await
}

pub async fn job(db: &Db, id: Uuid) -> Result<Option<Job>> {
    db.run(move |c| {
        c.prepare_cached(JOB)?
            .query_row(params![id], Job::from_row)
            .optional()
    })
    .await
}

/// The newest job a grab for `query` made in the last day, unless it failed:
/// asking again for what is already on its way is the same request.
pub async fn live_grab(db: &Db, query: &str) -> Result<Option<Job>> {
    let query = query.trim().to_string();
    let since = ts(&(chrono::Utc::now() - chrono::Duration::days(1)));
    db.run(move |c| {
        c.prepare_cached(LIVE_GRAB)?
            .query_row(params![query, since], Job::from_row)
            .optional()
    })
    .await
}

/// A job other than `except` fetching the whole folder `folder` from
/// `username`, or with `imported`, one that imported it in the last day:
/// asking for it again is the same request.
pub async fn job_of_source(
    db: &Db,
    username: &str,
    folder: &str,
    except: Option<Uuid>,
    imported: bool,
) -> Result<Option<Job>> {
    let (username, folder) = (username.to_string(), folder.to_string());
    let since = ts(&(chrono::Utc::now() - chrono::Duration::days(1)));
    db.run(move |c| {
        c.prepare_cached(JOB_OF_SOURCE)?
            .query_row(
                params![username, folder, since, except, imported],
                Job::from_row,
            )
            .optional()
    })
    .await
}

pub async fn job_files(db: &Db, id: Uuid) -> Result<Vec<JobFile>> {
    db.run(move |c| {
        c.prepare_cached(JOB_FILES)?
            .query_map(params![id], JobFile::from_row)?
            .collect()
    })
    .await
}

/// The files of every job in `ids`, by job, in one query.
pub async fn files_of_jobs(
    db: &Db,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Vec<JobFile>>> {
    let ids = id_list(ids);
    let rows: Vec<JobFile> = db
        .run(move |c| {
            c.prepare_cached(FILES_OF_JOBS)?
                .query_map(params![ids], JobFile::from_row)?
                .collect()
        })
        .await?;
    let mut by_job: std::collections::HashMap<Uuid, Vec<JobFile>> = Default::default();
    for f in rows {
        by_job.entry(f.job_id).or_default().push(f);
    }
    Ok(by_job)
}

pub async fn set_title(db: &Db, id: Uuid, title: &str) -> Result<()> {
    let title = title.to_string();
    db.run(move |c| {
        c.execute(
            "UPDATE jobs SET title = ?2 WHERE id = ?1",
            params![id, title],
        )?;
        Ok(())
    })
    .await
}

pub async fn set_status(db: &Db, id: Uuid, status: &str, error: Option<&str>) -> Result<()> {
    let (status, error) = (status.to_string(), error.map(str::to_string));
    db.run(move |c| {
        c.execute(
            concat!(
                "UPDATE jobs SET status = ?2, error = ?3, updated_at = ",
                now!(),
                " WHERE id = ?1"
            ),
            params![id, status, error],
        )?;
        Ok(())
    })
    .await
}

pub async fn set_import_log(db: &Db, id: Uuid, log: &str) -> Result<()> {
    let log = log.to_string();
    db.run(move |c| {
        c.execute(
            concat!(
                "UPDATE jobs SET import_log = ?2, updated_at = ",
                now!(),
                " WHERE id = ?1"
            ),
            params![id, log],
        )?;
        Ok(())
    })
    .await
}

/// Record how a job's album was decided, when the import chose otherwise
/// than it was asked.
pub async fn set_import_how(db: &Db, id: Uuid, how: &crate::jobs::How) -> Result<()> {
    let how = how.clone();
    db.run(move |c| {
        c.execute(
            "UPDATE jobs SET import_how = ?2 WHERE id = ?1",
            params![id, Json(&how)],
        )?;
        Ok(())
    })
    .await
}

pub async fn set_file_state(
    db: &Db,
    id: Uuid,
    peer: &str,
    remote: &[u8],
    state: &str,
    error: Option<&str>,
) -> Result<()> {
    let (peer, remote, state, error) = (
        peer.to_string(),
        remote.to_vec(),
        state.to_string(),
        error.map(str::to_string),
    );
    // A file's bytes count toward the lifetime total once, on the way into
    // completed. The transaction holds the write lock from its start, so
    // nothing changes the row between reading and updating it.
    db.run(move |c| {
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let prev: Option<(String, i64)> = tx
            .prepare_cached(FILE_STATE)?
            .query_row(params![id, peer, remote], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        // A file a person skipped stays skipped whatever the engine last
        // said of it: only `set_file_skipped` takes it back.
        let changed = tx.execute(
            "UPDATE job_files SET state = ?4, error = ?5 \
             WHERE job_id = ?1 AND peer = ?2 AND remote = ?3 AND state <> 'skipped'",
            params![id, peer, remote, state, error],
        )?;
        if let Some((was, size)) = prev
            && changed > 0
            && state == "completed"
            && was != "completed"
        {
            add_total(&tx, "downloaded_bytes", size)?;
        }
        tx.commit()
    })
    .await
}

/// A file's state, if the job still has it.
pub async fn file_state(db: &Db, id: Uuid, peer: &str, remote: &[u8]) -> Result<Option<String>> {
    let (peer, remote) = (peer.to_string(), remote.to_vec());
    db.run(move |c| {
        c.prepare_cached(FILE_STATE)?
            .query_row(params![id, peer, remote], |r| r.get(0))
            .optional()
    })
    .await
}

/// Skip a file, or queue a skipped one again.
pub async fn set_file_skipped(
    db: &Db,
    id: Uuid,
    peer: &str,
    remote: &[u8],
    skipped: bool,
) -> Result<()> {
    let (peer, remote) = (peer.to_string(), remote.to_vec());
    db.run(move |c| {
        c.execute(
            "UPDATE job_files SET state = ?4, error = NULL WHERE job_id = ?1 AND peer = ?2 AND remote = ?3",
            params![id, peer, remote, if skipped { "skipped" } else { "queued" }],
        )?;
        Ok(())
    })
    .await
}

fn add_total(c: &Connection, name: &str, by: i64) -> Result<()> {
    c.prepare_cached(
        "INSERT INTO totals (name, value) VALUES (?1, ?2) \
         ON CONFLICT (name) DO UPDATE SET value = value + excluded.value",
    )?
    .execute(params![name, by])?;
    Ok(())
}

pub async fn delete_job(db: &Db, id: Uuid) -> Result<()> {
    db.run(move |c| {
        c.execute("DELETE FROM jobs WHERE id = ?1", params![id])?;
        Ok(())
    })
    .await
}

/// The account's description and picture, if it has saved one.
pub async fn profile(db: &Db, account: &str) -> Result<Option<(String, Option<Vec<u8>>)>> {
    let account = account.to_string();
    db.run(move |c| {
        c.prepare_cached("SELECT description, picture FROM profiles WHERE account = ?1")?
            .query_row(params![account], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
    })
    .await
}

pub async fn save_profile(
    db: &Db,
    account: &str,
    description: &str,
    picture: Option<&[u8]>,
) -> Result<()> {
    let (account, description, picture) = (
        account.to_string(),
        description.to_string(),
        picture.map(<[u8]>::to_vec),
    );
    db.run(move |c| {
        c.execute(
            "INSERT INTO profiles (account, description, picture) VALUES (?1, ?2, ?3) \
             ON CONFLICT (account) DO UPDATE SET description = EXCLUDED.description, picture = EXCLUDED.picture",
            params![account, description, picture],
        )?;
        Ok(())
    })
    .await
}

pub async fn bans(db: &Db, account: &str) -> Result<Vec<String>> {
    let account = account.to_string();
    db.run(move |c| {
        c.prepare_cached("SELECT username FROM bans WHERE account = ?1 ORDER BY username")?
            .query_map(params![account], |r| r.get(0))?
            .collect()
    })
    .await
}

pub async fn set_ban(db: &Db, account: &str, username: &str, banned: bool) -> Result<()> {
    let q = if banned {
        "INSERT INTO bans (account, username) VALUES (?1, ?2) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM bans WHERE account = ?1 AND username = ?2"
    };
    let (account, username) = (account.to_string(), username.to_string());
    db.run(move |c| {
        c.execute(q, params![account, username])?;
        Ok(())
    })
    .await
}

pub async fn ban_patterns(db: &Db, account: &str) -> Result<Vec<String>> {
    let account = account.to_string();
    db.run(move |c| {
        c.prepare_cached("SELECT pattern FROM ban_patterns WHERE account = ?1 ORDER BY pattern")?
            .query_map(params![account], |r| r.get(0))?
            .collect()
    })
    .await
}

/// Whether a row was added or removed.
pub async fn set_ban_pattern(db: &Db, account: &str, pattern: &str, banned: bool) -> Result<bool> {
    let q = if banned {
        "INSERT INTO ban_patterns (account, pattern) VALUES (?1, ?2) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM ban_patterns WHERE account = ?1 AND pattern = ?2"
    };
    let (account, pattern) = (account.to_string(), pattern.to_string());
    db.run(move |c| Ok(c.execute(q, params![account, pattern])? > 0))
        .await
}

pub async fn set_imported(db: &Db, id: Uuid, path: &str) -> Result<()> {
    let path = path.to_string();
    db.run(move |c| {
        c.execute(
            concat!("UPDATE jobs SET status = 'imported', library_path = ?2, error = NULL, candidates = NULL, updated_at = ", now!(), " WHERE id = ?1"),
            params![id, path],
        )?;
        Ok(())
    })
    .await
}

pub async fn set_review(
    db: &Db,
    id: Uuid,
    reason: &str,
    candidates: &[sift::Candidate],
) -> Result<()> {
    let (reason, candidates) = (reason.to_string(), Json(candidates.to_vec()));
    db.run(move |c| {
        c.execute(
            concat!(
                "UPDATE jobs SET status = 'review', error = ?2, candidates = ?3, updated_at = ",
                now!(),
                " WHERE id = ?1"
            ),
            params![id, reason, candidates],
        )?;
        Ok(())
    })
    .await
}

/// Releases a job could be, kept while it waits so a person can choose one
/// before it reaches review.
pub async fn set_candidates(db: &Db, id: Uuid, candidates: &[sift::Candidate]) -> Result<()> {
    let candidates = Json(candidates.to_vec());
    db.run(move |c| {
        c.execute(
            "UPDATE jobs SET candidates = ?2 WHERE id = ?1",
            params![id, candidates],
        )?;
        Ok(())
    })
    .await
}

pub async fn set_analysis(
    db: &Db,
    id: Uuid,
    analysis: &[crate::analysis::TrackAnalysis],
) -> Result<()> {
    let analysis = Json(analysis.to_vec());
    db.run(move |c| {
        c.execute(
            concat!(
                "UPDATE jobs SET analysis = ?2, updated_at = ",
                now!(),
                " WHERE id = ?1"
            ),
            params![id, analysis],
        )?;
        Ok(())
    })
    .await
}

/// The states a job waiting on a person's decision is in.
pub const DECIDED: &[&str] = &["review", "suspect", "failed"];

/// Move a job from one of `from` to `importing`, recording how the import
/// is to decide the album. One statement, so two requests for the same job
/// cannot both succeed, and a restart finds the decision with the status.
/// The count of put-off tries carries over only from `waiting`: a person's
/// retry or decision starts it again.
/// `approve` marks it approved in the same write, so a job is never left
/// `importing` without the approval its import needs.
pub async fn claim_import(
    db: &Db,
    id: Uuid,
    from: &[&str],
    how: &crate::jobs::How,
    approve: bool,
) -> Result<bool> {
    let (from, how) = (serde_json::to_string(from).unwrap_or_default(), how.clone());
    db.run(move |c| {
        Ok(c.query_row(
            concat!(
                "UPDATE jobs SET status = 'importing', error = NULL, import_how = ?3, \
                 approved = approved OR ?4, defer_tries = CASE WHEN status = 'waiting' THEN defer_tries ELSE 0 END, updated_at = ",
                now!(),
                " WHERE id = ?1 AND status IN (SELECT value FROM json_each(?2)) RETURNING id"
            ),
            params![id, from, Json(&how), approve],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
    })
    .await
}

/// Put an `importing` job's import off until a metadata service is back:
/// `waiting`, with `error` saying why. Refused, and `None`, once it has been
/// put off `limit` times or when the job has moved on; otherwise the number
/// of times so far.
pub async fn defer_import(
    db: &Db,
    id: Uuid,
    error: &str,
    limit: u32,
    wait: std::time::Duration,
) -> Result<Option<u32>> {
    let error = error.to_string();
    let wait = format!("+{:.3} seconds", wait.as_secs_f64());
    db.run(move |c| {
        c.query_row(
            concat!(
                "UPDATE jobs SET status = 'waiting', error = ?2, defer_tries = defer_tries + 1, \
                 retry_at = strftime('%Y-%m-%dT%H:%M:%f+00:00', 'now', ?4), updated_at = ",
                now!(),
                " WHERE id = ?1 AND status = 'importing' AND defer_tries < ?3 RETURNING defer_tries"
            ),
            params![id, error, limit, wait],
            |r| r.get(0),
        )
        .optional()
    })
    .await
}

pub(crate) const DUE_WAITING: &str = concat!(
    "SELECT * FROM jobs WHERE status = 'waiting' AND retry_at <= ",
    now!()
);

/// Jobs put off for a metadata service whose time to try again has come.
pub async fn due_waiting(db: &Db) -> Result<Vec<Job>> {
    db.run(move |c| {
        c.prepare_cached(DUE_WAITING)?
            .query_map([], Job::from_row)?
            .collect::<Result<_>>()
    })
    .await
}

/// Move a job from one of `from` to `to` with `error`, in one statement, so
/// a job that has moved on meanwhile (cancelled, removed) is left alone.
/// Whether it moved.
pub async fn move_status(
    db: &Db,
    id: Uuid,
    from: &[&str],
    to: &str,
    error: Option<&str>,
) -> Result<bool> {
    let (from, to, error) = (
        serde_json::to_string(from).unwrap_or_default(),
        to.to_string(),
        error.map(str::to_string),
    );
    db.run(move |c| {
        Ok(c.query_row(
            concat!(
                "UPDATE jobs SET status = ?2, error = ?4, updated_at = ",
                now!(),
                " WHERE id = ?1 AND status IN (SELECT value FROM json_each(?3)) RETURNING id"
            ),
            params![id, to, from, error],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
    })
    .await
}

pub async fn set_as_is_blocker(db: &Db, id: Uuid, blocker: &str) -> Result<()> {
    let blocker = blocker.to_string();
    db.run(move |c| {
        c.execute(
            "UPDATE jobs SET as_is_blocker = ?2 WHERE id = ?1",
            params![id, blocker],
        )?;
        Ok(())
    })
    .await
}

/// Lifetime totals by name: `uploaded_bytes`, `downloaded_bytes`, and
/// `uploads_<state>`.
pub async fn totals(db: &Db) -> Result<Vec<(String, i64)>> {
    db.run(|c| {
        c.prepare_cached("SELECT name, value FROM totals ORDER BY name")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    })
    .await
}

/// Distinct users an upload has finished to: in the last day, the last week,
/// and ever.
pub async fn served_user_counts(db: &Db) -> Result<(i64, i64, i64)> {
    let now = chrono::Utc::now();
    let (day, week) = (
        ts(&(now - chrono::Duration::days(1))),
        ts(&(now - chrono::Duration::days(7))),
    );
    db.run(move |c| {
        c.query_row(
            "SELECT \
                 COUNT(*) FILTER (WHERE last_served >= ?1), \
                 COUNT(*) FILTER (WHERE last_served >= ?2), \
                 COUNT(*) \
             FROM served_users",
            params![day, week],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Every query on a hot path is answered from an index. A full `SCAN`
    /// does not fail, it only grows with the data, so it is caught here.
    #[tokio::test]
    async fn hot_queries_do_not_scan() {
        let db = Db::memory().await;
        let hot = [
            JOBS,
            JOBS_OF_STATUS,
            ACTIVE_JOBS,
            SETTLED_JOBS,
            DUE_WAITING,
            LIVE_GRAB,
            JOB_FILES,
            FILES_OF_JOBS,
            FILE_STATE,
            EVENTS_SINCE,
            JOB_EVENTS,
            LAST_MOVES,
            UNREAD_FROM,
            UNDECIDED,
            FILED_SINCE,
            STALLED_PEERS,
            RECENT_UPLOADS,
            UPLOAD_TOTALS,
            crate::social::CONVERSATIONS,
            crate::social::THREAD,
            crate::social::UNREAD,
            crate::social::PEER_UNREAD,
            crate::social::NEXT_WISH,
            crate::auth::session::SESSION,
        ];
        for sql in hot {
            let plan: Vec<String> = db
                .run(move |c| {
                    let mut s = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                    let nulls = std::iter::repeat_n(rusqlite::types::Null, s.parameter_count());
                    s.query_map(rusqlite::params_from_iter(nulls), |r| r.get("detail"))?
                        .collect()
                })
                .await
                .unwrap();
            // `SCAN t` alone reads every row; `SCAN t USING INDEX` walks an
            // index in order and stops at the LIMIT.
            let scans: Vec<_> = plan
                .iter()
                .filter(|d| {
                    d.starts_with("SCAN ") && !d.contains(" USING ") && !d.contains("VIRTUAL TABLE")
                })
                .collect();
            assert!(scans.is_empty(), "{sql}\n{plan:#?}");
        }
    }

    #[tokio::test]
    async fn the_library_queue_outlives_a_restart() {
        let db = Db::memory().await;
        let paths = |p: &[&str]| p.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        let attached = HashMap::from([("k".to_string(), "v".to_string())]);
        let first = queue_library_action(&db, "refile", &paths(&["/a", "/b"]), &HashMap::new(), "")
            .await
            .unwrap();
        let second = queue_library_action(&db, "edit", &paths(&["/b"]), &attached, "x")
            .await
            .unwrap();
        assert!(second > first);
        library_action_did(&db, first, "/a", Some("/A"))
            .await
            .unwrap();
        library_action_did(&db, first, "/b", None).await.unwrap();

        let queued = library_queue(&db).await.unwrap();
        assert_eq!(queued.len(), 2);
        assert_eq!(
            queued[0].done,
            HashMap::from([
                ("/a".to_string(), Some("/A".to_string())),
                ("/b".to_string(), None)
            ])
        );
        assert_eq!(
            (
                queued[1].action.as_str(),
                &queued[1].attached,
                queued[1].split.as_str()
            ),
            ("edit", &attached, "x")
        );

        finish_library_action(&db, first, vec![(second, paths(&["/B"]), HashMap::new())])
            .await
            .unwrap();
        library_action_did(&db, first, "/c", None).await.unwrap();
        let queued = library_queue(&db).await.unwrap();
        assert_eq!(queued.len(), 1, "an ended action is not taken up again");
        assert_eq!(
            (queued[0].paths.clone(), queued[0].done.len()),
            (paths(&["/B"]), 0)
        );
        let left: i64 = db
            .run(|c| c.query_row("SELECT count(*) FROM library_queue_done", [], |r| r.get(0)))
            .await
            .unwrap();
        assert_eq!(
            left, 0,
            "an album recorded after its action ended is not kept"
        );
    }

    #[tokio::test]
    async fn a_jobs_history_is_in_order_and_outlives_it() {
        let db = Db::memory().await;
        let j = job("a", "downloading");
        insert_job(&db, &j, &[]).await.unwrap();
        for outcome in ["fallback", "failed"] {
            record_event(
                &db,
                j.id,
                "a",
                Some("peer"),
                outcome,
                Some("peer_failed"),
                None,
            )
            .await
            .unwrap();
        }
        record_event(&db, Uuid::new_v4(), "b", None, "imported", None, None)
            .await
            .unwrap();
        // The same instant for all, so only insertion order can sort them.
        db.run(|c| {
            c.execute(
                "UPDATE job_events SET at = '2026-01-01T00:00:00.000+00:00'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
        delete_job(&db, j.id).await.unwrap();
        let events = job_events(&db, j.id).await.unwrap();
        let seen: Vec<_> = events
            .iter()
            .map(|e| (e.outcome.as_str(), e.peer.as_deref()))
            .collect();
        assert_eq!(seen, [("fallback", Some("peer")), ("failed", Some("peer"))]);
    }

    fn job(title: &str, status: &str) -> Job {
        let mut job = Job::new(
            "me".into(),
            title.into(),
            Source::Files {
                username: "peer".into(),
                folder: None,
                picked: false,
            },
            Vec::new(),
        );
        job.status = status.into();
        job
    }

    fn file(job: &Job, name: &str, size: i64) -> JobFile {
        JobFile {
            job_id: job.id,
            peer: "peer".into(),
            remote: name.as_bytes().to_vec(),
            size,
            subdir: String::new(),
            state: "queued".into(),
            error: None,
        }
    }

    #[tokio::test]
    async fn files_of_several_jobs_come_back_by_job() {
        let db = Db::memory().await;
        let (a, b, c) = (
            job("a", "downloading"),
            job("b", "downloading"),
            job("c", "downloading"),
        );
        insert_job(&db, &a, &[file(&a, "1", 1), file(&a, "2", 2)])
            .await
            .unwrap();
        insert_job(&db, &b, &[file(&b, "3", 3)]).await.unwrap();
        insert_job(&db, &c, &[file(&c, "4", 4)]).await.unwrap();
        let by_job = files_of_jobs(&db, &[a.id, b.id]).await.unwrap();
        assert_eq!(by_job[&a.id].len(), 2);
        assert_eq!(by_job[&b.id].len(), 1);
        assert!(!by_job.contains_key(&c.id));
        assert!(files_of_jobs(&db, &[]).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_file_counts_toward_downloaded_bytes_once() {
        let db = Db::memory().await;
        let j = job("a", "downloading");
        insert_job(&db, &j, &[file(&j, "1", 100)]).await.unwrap();
        for state in ["transferring", "completed", "completed"] {
            set_file_state(&db, j.id, "peer", b"1", state, None)
                .await
                .unwrap();
        }
        assert_eq!(
            totals(&db).await.unwrap(),
            vec![("downloaded_bytes".to_string(), 100)]
        );
        assert_eq!(job_files(&db, j.id).await.unwrap()[0].state, "completed");
    }

    #[tokio::test]
    async fn times_set_by_sql_and_by_rust_compare_as_times() {
        let db = Db::memory().await;
        let j = job("Burial Untrue", "downloading");
        insert_job(&db, &j, &[]).await.unwrap();
        // Created by the column default; looked for with a cutoff bound
        // from Rust.
        let found = live_grab(&db, "burial untrue").await.unwrap().unwrap();
        assert_eq!(found.id, j.id);
        assert!((chrono::Utc::now() - found.created_at).num_seconds() < 5);
        let old = ts(&(chrono::Utc::now() - chrono::Duration::hours(25)));
        db.run(move |c| c.execute("UPDATE jobs SET created_at = ?1", params![old]))
            .await
            .unwrap();
        assert!(live_grab(&db, "burial untrue").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_put_off_import_waits_counts_its_tries_and_stops_at_the_limit() {
        let db = Db::memory().await;
        let job = job("a", "importing");
        insert_job(&db, &job, &[]).await.unwrap();
        assert_eq!(
            defer_import(&db, job.id, "down", 2, std::time::Duration::ZERO)
                .await
                .unwrap(),
            Some(1)
        );
        assert_eq!(
            super::job(&db, job.id).await.unwrap().unwrap().status,
            "waiting"
        );
        // Due once its wait has passed, which here is at once.
        assert_eq!(due_waiting(&db).await.unwrap().len(), 1);
        let later = super::tests::job("b", "importing");
        insert_job(&db, &later, &[]).await.unwrap();
        let wait = std::time::Duration::from_secs(300);
        defer_import(&db, later.id, "down", 2, wait).await.unwrap();
        assert_eq!(due_waiting(&db).await.unwrap().len(), 1, "b is not due yet");
        let retry_at = super::job(&db, later.id)
            .await
            .unwrap()
            .unwrap()
            .retry_at
            .unwrap();
        let ahead = (retry_at - chrono::Utc::now()).num_seconds();
        assert!((295..=300).contains(&ahead), "{ahead}");
        // Back to importing from waiting keeps the count.
        let how = crate::jobs::How::Match(None);
        assert!(
            claim_import(&db, job.id, &["waiting"], &how, false)
                .await
                .unwrap()
        );
        assert_eq!(
            defer_import(&db, job.id, "down", 2, std::time::Duration::ZERO)
                .await
                .unwrap(),
            Some(2)
        );
        assert!(
            claim_import(&db, job.id, &["waiting"], &how, false)
                .await
                .unwrap()
        );
        assert_eq!(
            defer_import(&db, job.id, "down", 2, std::time::Duration::ZERO)
                .await
                .unwrap(),
            None
        );
        // A person's retry from failed starts the count again.
        set_status(&db, job.id, "failed", None).await.unwrap();
        assert!(
            claim_import(&db, job.id, &["failed"], &how, false)
                .await
                .unwrap()
        );
        assert_eq!(
            defer_import(&db, job.id, "down", 2, std::time::Duration::ZERO)
                .await
                .unwrap(),
            Some(1)
        );
    }

    #[tokio::test]
    async fn a_waiting_job_keeps_its_candidates_to_choose_from() {
        let db = Db::memory().await;
        let job = job("a", "importing");
        insert_job(&db, &job, &[]).await.unwrap();
        let discogs = sift::Candidate {
            id: "discogs:1".into(),
            title: "Elgar".into(),
            artist: "Barbirolli".into(),
            date: None,
            country: None,
            media: None,
            disambiguation: None,
            tracks: 4,
            distance: 0.2,
            missing: 0,
            extra: 0,
        };
        set_candidates(&db, job.id, std::slice::from_ref(&discogs))
            .await
            .unwrap();
        defer_import(&db, job.id, "down", 24, std::time::Duration::ZERO)
            .await
            .unwrap();
        let waiting = super::job(&db, job.id).await.unwrap().unwrap();
        assert_eq!(waiting.status, "waiting");
        let kept = waiting.candidates.unwrap().0;
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "discogs:1");
        // And a person can resolve it from there.
        let how = crate::jobs::How::Match(Some("discogs:1".into()));
        assert!(
            claim_import(&db, job.id, &["waiting"], &how, false)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn jobs_list_by_status_newest_first() {
        let db = Db::memory().await;
        let (a, b) = (job("a", "downloading"), job("b", "imported"));
        insert_job(&db, &a, &[]).await.unwrap();
        insert_job(&db, &b, &[]).await.unwrap();
        set_status(&db, a.id, "importing", None).await.unwrap();
        assert_eq!(jobs(&db, None, 10).await.unwrap().len(), 2);
        let importing = jobs(&db, Some("importing"), 10).await.unwrap();
        assert_eq!(importing.len(), 1);
        assert_eq!(importing[0].id, a.id);
        let (from, how) = (DECIDED, &crate::jobs::How::Match(None));
        assert!(!claim_import(&db, a.id, from, how, false).await.unwrap());
        set_status(&db, a.id, "review", None).await.unwrap();
        assert!(claim_import(&db, a.id, from, how, false).await.unwrap());
        assert!(!claim_import(&db, a.id, from, how, false).await.unwrap());
    }

    #[tokio::test]
    async fn conversations_show_the_latest_message_and_unread_count() {
        let db = Db::memory().await;
        let rows = db
            .run(|c| {
                for (peer, out, body, at) in [
                    ("ann", false, "first", "2026-10-01T10:00:00+00:00"),
                    ("ann", false, "second", "2026-10-01T11:00:00.5+00:00"),
                    ("ann", true, "reply", "2026-10-01T11:00:00+00:00"),
                    ("bob", true, "hello", "2026-10-01T09:00:00+00:00"),
                ] {
                    c.execute(
                        "INSERT INTO messages (account, peer, outgoing, body, at) VALUES ('me', ?1, ?2, ?3, ?4)",
                        params![peer, out, body, at],
                    )?;
                }
                c.prepare(crate::social::CONVERSATIONS)?
                    .query_map(params!["me"], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(4)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>>>()
            })
            .await
            .unwrap();
        let view: Vec<_> = rows
            .iter()
            .map(|r| (r.0.as_str(), r.1.as_str(), r.2))
            .collect();
        assert_eq!(view, [("ann", "second", 2), ("bob", "hello", 0)]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_database_reads_what_its_writer_wrote() {
        let path = std::env::temp_dir().join(format!("slsk-{}.db", Uuid::new_v4()));
        let db = Db::open(&path).await.unwrap();
        let j = job("a", "downloading");
        insert_job(&db, &j, &[]).await.unwrap();
        assert_eq!(super::job(&db, j.id).await.unwrap().unwrap().title, "a");
        let mode: String = db
            .run(|c| c.query_row("PRAGMA journal_mode", [], |r| r.get(0)))
            .await
            .unwrap();
        assert_eq!(mode, "wal");
        drop(db);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    /// A database sqlx migrated keeps its schema: its recorded migrations
    /// count as applied rather than running again over existing tables.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_database_migrated_by_sqlx_opens_as_is() {
        let path = std::env::temp_dir().join(format!("slsk-{}.db", Uuid::new_v4()));
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(MIGRATIONS[0]).unwrap();
            c.execute_batch(
                "CREATE TABLE _sqlx_migrations (version BIGINT PRIMARY KEY, success BOOLEAN NOT NULL); \
                 INSERT INTO _sqlx_migrations VALUES (1, TRUE);",
            )
            .unwrap();
        }
        let db = Db::open(&path).await.unwrap();
        let version: i64 = db
            .run(|c| c.query_row("PRAGMA user_version", [], |r| r.get(0)))
            .await
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as i64);
        drop(db);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    #[tokio::test]
    async fn a_status_moves_only_from_the_states_named() {
        let db = Db::memory().await;
        let j = job("a", "imported");
        insert_job(&db, &j, &[]).await.unwrap();
        assert!(
            !move_status(&db, j.id, &["downloading"], "cancelled", None)
                .await
                .unwrap()
        );
        assert_eq!(
            super::job(&db, j.id).await.unwrap().unwrap().status,
            "imported"
        );
        assert!(
            move_status(&db, j.id, &["downloading", "imported"], "removing", None)
                .await
                .unwrap()
        );
        assert_eq!(
            super::job(&db, j.id).await.unwrap().unwrap().status,
            "removing"
        );
    }

    #[tokio::test]
    async fn a_folder_in_hand_is_found_by_peer_and_path() {
        let db = Db::memory().await;
        let files = |folder: &str, picked: bool| {
            Json(Source::Files {
                username: "teamnatour".into(),
                folder: Some(folder.into()),
                picked,
            })
        };
        let mut j = job("Liquid", "downloading");
        j.source = files(r"music\Recoil\Liquid", false);
        insert_job(&db, &j, &[file(&j, "01.flac", 10)])
            .await
            .unwrap();
        let found = |user: &'static str, folder: &'static str, except, imported| {
            let db = db.clone();
            async move {
                job_of_source(&db, user, folder, except, imported)
                    .await
                    .unwrap()
                    .map(|j| j.id)
            }
        };
        let liquid = r"music\Recoil\Liquid";
        assert_eq!(found("teamnatour", liquid, None, false).await, Some(j.id));
        assert_eq!(found("teamnatour", liquid, Some(j.id), false).await, None);
        assert_eq!(found("someone", liquid, None, false).await, None);
        assert_eq!(
            found("teamnatour", r"music\Recoil", None, false).await,
            None
        );

        // A track picked from a folder is not the folder.
        let mut p = job("01", "downloading");
        p.source = files(r"music\Recoil\Bloodline", true);
        insert_job(&db, &p, &[]).await.unwrap();
        assert_eq!(
            found("teamnatour", r"music\Recoil\Bloodline", None, true).await,
            None
        );

        let mut g = job("recoil liquid", "downloading");
        g.source = Json(Source::Soulseek {
            username: "paper".into(),
            folder: r"Music\Recoil\Liquid".into(),
            folder_raw: br"Music\Recoil\Liquid".to_vec(),
        });
        insert_job(&db, &g, &[]).await.unwrap();
        let paper = r"Music\Recoil\Liquid";
        assert_eq!(found("paper", paper, None, false).await, Some(g.id));
        move_status(&db, g.id, &["downloading"], "failed", None)
            .await
            .unwrap();
        assert_eq!(
            found("paper", paper, None, true).await,
            None,
            "a failed job is not in hand"
        );

        move_status(&db, j.id, &["downloading"], "imported", None)
            .await
            .unwrap();
        assert_eq!(
            found("teamnatour", liquid, None, false).await,
            None,
            "imported is not in hand"
        );
        assert_eq!(
            found("teamnatour", liquid, None, true).await,
            Some(j.id),
            "but counts as taken for a fallback, for a day"
        );
    }

    #[tokio::test]
    async fn a_new_source_does_not_revive_a_cancelled_job() {
        let db = Db::memory().await;
        let j = job("a", "cancelled");
        insert_job(&db, &j, &[file(&j, "01.flac", 10)])
            .await
            .unwrap();
        let source = Source::Files {
            username: "other".into(),
            folder: None,
            picked: false,
        };
        let moved = replace_files(&db, j.id, &source, &[], &[file(&j, "02.flac", 10)])
            .await
            .unwrap();
        assert!(!moved);
        assert_eq!(
            super::job(&db, j.id).await.unwrap().unwrap().status,
            "cancelled"
        );
        assert_eq!(job_files(&db, j.id).await.unwrap().len(), 1);

        let k = job("b", "review");
        insert_job(&db, &k, &[]).await.unwrap();
        assert!(
            replace_files(&db, k.id, &source, &[], &[file(&k, "01.flac", 10)])
                .await
                .unwrap()
        );
        assert_eq!(
            super::job(&db, k.id).await.unwrap().unwrap().status,
            "downloading"
        );
    }

    #[tokio::test]
    async fn an_import_keeps_how_it_was_asked() {
        let db = Db::memory().await;
        let j = job("a", "review");
        insert_job(&db, &j, &[]).await.unwrap();
        let how = crate::jobs::How::Match(Some("release".into()));
        assert!(claim_import(&db, j.id, DECIDED, &how, false).await.unwrap());
        let read = super::job(&db, j.id).await.unwrap().unwrap().import_how;
        assert!(matches!(read, Some(crate::jobs::How::Match(Some(r))) if r == "release"));
        // A decision written by a build whose `How` differed reads as none,
        // rather than failing every query that lists the job.
        db.run(move |c| {
            c.execute(
                "UPDATE jobs SET import_how = '{\"Gone\":1}' WHERE id = ?1",
                params![j.id],
            )
        })
        .await
        .unwrap();
        assert!(
            super::job(&db, j.id)
                .await
                .unwrap()
                .unwrap()
                .import_how
                .is_none()
        );
    }

    #[tokio::test]
    async fn search_tabs_keep_their_folders_and_find_the_same_words() {
        use crate::folders::{File, Folder};
        let db = Db::memory().await;
        let id = open_search_tab(&db, "Artist Album", true).await.unwrap();
        assert_eq!(
            find_search_tab(&db, "artist album", true)
                .await
                .unwrap()
                .map(|t| t.id),
            Some(id)
        );
        assert!(
            find_search_tab(&db, "artist album", false)
                .await
                .unwrap()
                .is_none()
        );
        // A Latin-1 path must come back byte for byte.
        let raw = slsk_engine::slsk_proto::RawStr(b"@@m\\Caf\xe9".to_vec().into());
        let folder = Folder {
            username: "u".into(),
            path: raw.to_string_lossy(),
            remote_path: raw.clone(),
            files: vec![File {
                remote: raw.clone(),
                name: "a.flac".into(),
                size: 1,
                extension: "flac".into(),
                bitrate: None,
                duration: None,
                sample_rate: None,
                bit_depth: None,
            }],
            audio_files: 1,
            total_size: 1,
            lossless: true,
            bit_depth: None,
            sample_rate: None,
            bitrate: None,
            free_slot: true,
            speed: 0,
            queue_length: 0,
            score: 0.0,
        };
        finish_search_tab(&db, id, 3, 7, vec![folder], None)
            .await
            .unwrap();
        let tab = search_tab(&db, id).await.unwrap().unwrap();
        assert!(tab.searched_at.is_some());
        assert_eq!((tab.responses, tab.found), (3, 7));
        let kept = search_tab_folders(&db, id).await.unwrap();
        assert_eq!(kept[0].remote_path, raw);
        assert_eq!(kept[0].files[0].remote, raw);

        let pinned = open_search_tab(&db, "pinned", true).await.unwrap();
        pin_search_tab(&db, pinned, true).await.unwrap();
        close_search_tabs(&db, None).await.unwrap();
        let left: Vec<Uuid> = search_tabs(&db)
            .await
            .unwrap()
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(left, [pinned]);
    }
}
