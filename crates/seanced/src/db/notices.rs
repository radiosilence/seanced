//! What needs somebody, as the database has it, and the browsers that are told by web push.

use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{Db, Json, Result, ts, ts_from};

/// Peers with messages not yet read: the latest, and how many. With max(), SQLite takes the other columns from the row
/// that holds the maximum.
pub(crate) const UNREAD_FROM: &str = "SELECT peer, max(id), body, at, count(*) FROM messages \
     WHERE account = ?1 AND NOT read AND NOT outgoing GROUP BY peer";

/// Jobs that wait for a decision, and those that failed and were not dismissed.
pub(crate) const UNDECIDED: &str = "SELECT id, title, status, error, updated_at FROM jobs \
     WHERE status IN ('review', 'suspect', 'failed') AND NOT dismissed";

/// Wishes with copies found that nothing will grab by itself.
pub(crate) const FOUND: &str = "SELECT id, query, lossless, found, searched_at FROM wishes \
     WHERE account = ?1 AND job_id IS NULL AND NOT grab AND found > 0 AND NOT dismissed";

/// Albums filed after an event.
pub(crate) const FILED_SINCE: &str =
    "SELECT id, job_id, title FROM job_events WHERE id > ?1 AND outcome = 'imported' ORDER BY id";

/// The latest event before a time. Read once as the service starts, from the end.
const EVENT_BEFORE: &str = "SELECT id FROM job_events WHERE at < ?1 ORDER BY id DESC LIMIT 1";

type At = chrono::DateTime<chrono::Utc>;

pub struct UnreadFrom {
    pub peer: String,
    pub latest: i64,
    pub body: String,
    pub at: At,
    pub count: i64,
}

pub struct Undecided {
    pub id: Uuid,
    pub title: String,
    pub status: String,
    pub error: Option<String>,
    pub at: At,
}

pub struct Found {
    pub id: Uuid,
    pub query: String,
    pub lossless: bool,
    pub copies: i64,
    pub at: Option<At>,
}

pub struct Waiting {
    pub messages: Vec<UnreadFrom>,
    pub jobs: Vec<Undecided>,
    pub wishes: Vec<Found>,
}

/// All that needs somebody, for `account` if there is one.
pub async fn waiting(db: &Db, account: Option<String>) -> Result<Waiting> {
    db.run(move |c| {
        let messages = c
            .prepare_cached(UNREAD_FROM)?
            .query_map([&account], |r| {
                Ok(UnreadFrom {
                    peer: r.get(0)?,
                    latest: r.get(1)?,
                    body: r.get(2)?,
                    at: ts_from(&r.get::<_, String>(3)?)?,
                    count: r.get(4)?,
                })
            })?
            .collect::<Result<_>>()?;
        let jobs = c
            .prepare_cached(UNDECIDED)?
            .query_map([], |r| {
                Ok(Undecided {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    status: r.get(2)?,
                    error: r.get(3)?,
                    at: ts_from(&r.get::<_, String>(4)?)?,
                })
            })?
            .collect::<Result<_>>()?;
        let wishes = c
            .prepare_cached(FOUND)?
            .query_map([&account], |r| {
                let at: Option<String> = r.get(4)?;
                Ok(Found {
                    id: r.get(0)?,
                    query: r.get(1)?,
                    lossless: r.get(2)?,
                    copies: r.get(3)?,
                    at: at.as_deref().map(ts_from).transpose()?,
                })
            })?
            .collect::<Result<_>>()?;
        Ok(Waiting {
            messages,
            jobs,
            wishes,
        })
    })
    .await
}

/// The latest event of any job before `time`, or 0 if there is none.
pub async fn event_before(db: &Db, time: At) -> Result<i64> {
    db.run(move |c| {
        let event = c.query_row(EVENT_BEFORE, [ts(&time)], |r| r.get(0));
        Ok(event.optional()?.unwrap_or(0))
    })
    .await
}

/// The albums filed after the event `since`: each one's event, job and title.
pub async fn filed_since(db: &Db, since: i64) -> Result<Vec<(i64, Uuid, String)>> {
    db.run(move |c| {
        c.prepare_cached(FILED_SINCE)?
            .query_map([since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    })
    .await
}

pub async fn dismiss_failed(db: &Db, id: Uuid) -> Result<()> {
    db.run(move |c| {
        c.execute(
            "UPDATE jobs SET dismissed = TRUE WHERE id = ?1 AND status = 'failed'",
            [id],
        )
    })
    .await?;
    Ok(())
}

pub async fn dismiss_wish(db: &Db, id: Uuid) -> Result<()> {
    db.run(move |c| c.execute("UPDATE wishes SET dismissed = TRUE WHERE id = ?1", [id]))
        .await?;
    Ok(())
}

/// A browser that is sent notifications.
#[derive(Debug, Clone, PartialEq)]
pub struct PushTo {
    pub endpoint: String,
    /// What the settings call it.
    pub name: String,
    pub browser: Vec<u8>,
    pub p256dh: Vec<u8>,
    pub auth: Vec<u8>,
    /// The kinds it is not sent.
    pub without: Vec<String>,
}

impl PushTo {
    fn from_row(r: &rusqlite::Row<'_>) -> Result<Self> {
        Ok(Self {
            endpoint: r.get("endpoint")?,
            name: r.get("name")?,
            browser: r.get("browser")?,
            p256dh: r.get("p256dh")?,
            auth: r.get("auth")?,
            without: r.get::<_, Json<Vec<String>>>("without")?.0,
        })
    }
}

/// Keeps a browser's subscription. One that is known is sent what it was.
pub async fn keep_push(db: &Db, to: PushTo) -> Result<()> {
    db.run(move |c| {
        c.execute(
            "INSERT INTO push_subscriptions (endpoint, name, browser, p256dh, auth, without) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT (endpoint) DO UPDATE SET name = excluded.name, browser = excluded.browser, \
             p256dh = excluded.p256dh, auth = excluded.auth",
            params![to.endpoint, to.name, to.browser, to.p256dh, to.auth, Json(&to.without)],
        )
    })
    .await?;
    Ok(())
}

/// Has the subscription at `endpoint` be of the sign-in `browser`, if there is one: a sign-out or somebody at another
/// browser may have ended it.
pub async fn renew_push(db: &Db, endpoint: String, browser: Vec<u8>) -> Result<()> {
    db.run(move |c| {
        c.execute(
            "UPDATE push_subscriptions SET browser = ?2 WHERE endpoint = ?1",
            params![endpoint, browser],
        )
    })
    .await?;
    Ok(())
}

/// The browsers sent notifications whose sign-in is not `browser`: each one's id, its name and since when.
pub async fn push_to_others(db: &Db, browser: Vec<u8>) -> Result<Vec<(i64, String, At)>> {
    db.run(move |c| {
        c.prepare_cached(
            "SELECT id, name, created_at FROM push_subscriptions WHERE browser <> ?1 ORDER BY id",
        )?
        .query_map([browser], |r| {
            Ok((r.get(0)?, r.get(1)?, ts_from(&r.get::<_, String>(2)?)?))
        })?
        .collect()
    })
    .await
}

pub async fn drop_push_by_id(db: &Db, id: i64) -> Result<()> {
    db.run(move |c| c.execute("DELETE FROM push_subscriptions WHERE id = ?1", [id]))
        .await?;
    Ok(())
}

pub async fn push_to_all(db: &Db) -> Result<Vec<PushTo>> {
    db.run(|c| {
        c.prepare_cached("SELECT * FROM push_subscriptions")?
            .query_map([], PushTo::from_row)?
            .collect()
    })
    .await
}

/// The subscription of the browser with this sign-in.
pub async fn push_to(db: &Db, browser: Vec<u8>) -> Result<Option<PushTo>> {
    db.run(move |c| {
        c.prepare_cached(
            "SELECT * FROM push_subscriptions WHERE browser = ?1 ORDER BY created_at DESC LIMIT 1",
        )?
        .query_row([browser], PushTo::from_row)
        .optional()
    })
    .await
}

pub async fn set_push_without(db: &Db, browser: Vec<u8>, without: Vec<String>) -> Result<()> {
    db.run(move |c| {
        c.execute(
            "UPDATE push_subscriptions SET without = ?2 WHERE browser = ?1",
            params![browser, Json(&without)],
        )
    })
    .await?;
    Ok(())
}

/// Forgets the subscription at `endpoint`, which its vendor no longer takes anything for.
pub async fn drop_push(db: &Db, endpoint: String) -> Result<()> {
    db.run(move |c| {
        c.execute(
            "DELETE FROM push_subscriptions WHERE endpoint = ?1",
            [endpoint],
        )
    })
    .await?;
    Ok(())
}

pub async fn drop_push_of(db: &Db, browser: Vec<u8>) -> Result<()> {
    db.run(move |c| {
        c.execute(
            "DELETE FROM push_subscriptions WHERE browser = ?1",
            [browser],
        )
    })
    .await?;
    Ok(())
}

pub async fn push_key(db: &Db) -> Result<Option<String>> {
    db.run(|c| {
        c.query_row("SELECT sealed FROM push_key", [], |r| r.get(0))
            .optional()
    })
    .await
}

/// Keeps a new key. Browsers subscribed to another would refuse what it signs, so they go.
pub async fn set_push_key(db: &Db, sealed: String) -> Result<()> {
    db.run(move |c| {
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM push_subscriptions", [])?;
        tx.execute(
            "INSERT OR REPLACE INTO push_key (only_one, sealed) VALUES (1, ?1)",
            [sealed],
        )?;
        tx.commit()
    })
    .await
}
