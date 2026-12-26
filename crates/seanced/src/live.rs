//! What changed, for the pages that show it.
//!
//! A page, or a part of one, [`follow`]s the topics of what it shows, and is loaded again once one of them has
//! [`changed`]. Three things tell of them:
//!
//! - the database: `topics.sql` says what each write is about, whichever code makes it. A call's are told once the call
//!   has ended, when what it wrote can be read by all;
//! - the engine, which one task compares with what it was ([`engine`]);
//! - what else is kept in memory, by the code that changes it.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Weak};

use askamastar::{Changes, Topics};
use parking_lot::Mutex;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::Null;
use rusqlite::{Connection, Error};
use tokio::sync::Notify;
use uuid::Uuid;

pub mod engine;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Topic {
    /// Which jobs there are, and the status of each.
    Jobs,
    /// One job: what is kept of it, its files and its history, and how far its import has got.
    Job(Uuid),
    /// What has happened to jobs, taken together.
    Outcomes,
    /// What the engine fetches from one peer: how far each file has got, and how fast.
    DownloadsFrom(String),
    /// How much one job has received of its link.
    Fetched(Uuid),
    /// The files being sent to others, and those waiting to be.
    Uploads,
    /// How far each of those has got, and how fast.
    Sending,
    /// Uploads recorded once they ended.
    Sent,
    /// Who is signed in to Soulseek, and whether they are connected.
    Account,
    /// How much this account shares.
    Shares,
    /// The upload slots and the speed limits.
    Settings,
    /// The total speeds, the searches made this hour and the distributed network.
    Network,
    /// Private messages, and which have been read.
    Messages,
    /// What was said in private with one user.
    MessagesWith(String),
    /// Which rooms are joined, and how many are in each.
    Rooms,
    /// One room: who is in it, and what is said there.
    Room(String),
    /// The server's list of public rooms.
    PublicRooms,
    /// Buddies, and whether they are online.
    Buddies,
    Wishes,
    Interests,
    /// Who is banned, once it has taken hold.
    Bans,
    /// This account's description and picture.
    Profile,
    /// Which search tabs there are, and how each stands.
    Searches,
    /// What one search tab keeps of what it found.
    Search(Uuid),
    /// What a running search has heard, by its words in lower case.
    Heard(String),
    /// The library's index, and what is worked out from it.
    Library,
    /// A run over the library: how far it has got, and those waiting.
    Run,
    /// Other users browsing, searching or downloading from our shares.
    Activity,
    /// What waits for somebody, as the notifications list it.
    Notices,
    /// What has just happened, as toasts.
    News,
    /// Which browsers are sent notifications, and of what.
    Push,
    /// What a page asked of a user, or of the server about them: their share list, their profile, whether they are online.
    Peer(String),
}

static TOPICS: LazyLock<Topics<Topic>> = LazyLock::new(Topics::default);

/// What is not a page and follows topics.
static LISTENING: Mutex<Vec<(&[Topic], Weak<Notify>)>> = Mutex::new(Vec::new());

/// Tells the pages that show any of `topics` that they have changed, and what [`listen`]s for them.
pub fn changed(topics: impl IntoIterator<Item = Topic>) {
    let topics: Vec<Topic> = topics.into_iter().collect();
    LISTENING.lock().retain(|(to, listener)| {
        let Some(listener) = listener.upgrade() else {
            return false;
        };
        if topics.iter().any(|topic| to.contains(topic)) {
            listener.notify_one();
        }
        true
    });
    TOPICS.changed(topics);
}

/// Is notified as any of `topics` changes, for as long as it is held. Changes that come before it is waited for are one.
pub fn listen(topics: &'static [Topic]) -> Arc<Notify> {
    let listener = Arc::new(Notify::new());
    LISTENING.lock().push((topics, Arc::downgrade(&listener)));
    listener
}

pub fn follow(topics: impl IntoIterator<Item = Topic>) -> Changes {
    TOPICS.follow(topics)
}

thread_local! {
    /// What the database call running on this thread has written about, and not yet told.
    static WRITTEN: RefCell<HashSet<Topic>> = RefCell::default();
}

/// Has `conn` note what is written on it, for [`announce`].
pub fn note_writes(conn: &Connection) -> rusqlite::Result<()> {
    conn.create_scalar_function("tell", -1, FunctionFlags::SQLITE_UTF8, |about| {
        let topic = match about.get_raw(0).as_str()? {
            "jobs" => Topic::Jobs,
            "job" => Topic::Job(about.get(1)?),
            "outcomes" => Topic::Outcomes,
            "sent" => Topic::Sent,
            "messages" => Topic::Messages,
            "messages with" => Topic::MessagesWith(about.get(1)?),
            "buddies" => Topic::Buddies,
            "wishes" => Topic::Wishes,
            "interests" => Topic::Interests,
            "searches" => Topic::Searches,
            "search" => Topic::Search(about.get(1)?),
            "push" => Topic::Push,
            other => return Err(Error::UserFunctionError(format!("no topic {other}").into())),
        };
        WRITTEN.with_borrow_mut(|written| written.insert(topic));
        Ok(Null)
    })?;
    conn.execute_batch(include_str!("live/topics.sql"))
}

/// Tells of what the database call on this thread wrote, now that it has ended. What was rolled back is told of as well:
/// the pages load it, and find it as it was.
pub fn announce() {
    let written = WRITTEN.take();
    if !written.is_empty() {
        changed(written);
    }
}

/// State held in memory that pages show.
#[derive(Default)]
pub struct Watched<T>(Mutex<T>);

impl<T> Watched<T> {
    pub fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }

    /// To read it, or to change what no page shows.
    pub fn lock(&self) -> parking_lot::MutexGuard<'_, T> {
        self.0.lock()
    }

    /// Makes `change`, which says what is changed by it: that is told once the lock is free.
    pub fn write<I: IntoIterator<Item = Topic>>(&self, change: impl FnOnce(&mut T) -> I) {
        let topics = change(&mut self.0.lock());
        changed(topics);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each tells of what it is about and of nothing else, those SQLite makes of it by itself included.
    #[tokio::test]
    async fn a_write_tells_of_what_it_is_about() {
        let db = crate::db::Db::memory().await;
        let job = || Topic::Job(Uuid::from_u128(1));
        let writes = [
            (
                "INSERT INTO jobs (id, account, title, source, alternates, status) \
                 VALUES (unhex('00000000000000000000000000000001'), 'me', 'Album', '{}', '[]', 'downloading')",
                vec![Topic::Jobs],
            ),
            (
                "INSERT INTO job_files (job_id, peer, remote, size, subdir) SELECT id, 'ann', x'61', 1, '' FROM jobs",
                vec![job()],
            ),
            ("UPDATE job_files SET state = 'completed'", vec![job()]),
            (
                "UPDATE jobs SET status = 'downloading', error = 'why'",
                vec![job()],
            ),
            (
                "UPDATE jobs SET status = 'failed'",
                vec![Topic::Jobs, job()],
            ),
            (
                "INSERT INTO job_events (job_id, title, version, outcome) SELECT id, title, '0', 'failed' FROM jobs",
                vec![Topic::Outcomes, job()],
            ),
            (
                "INSERT INTO wishes (id, account, query, lossless, grab, job_id) \
                 SELECT id, 'me', 'album', TRUE, TRUE, id FROM jobs",
                vec![Topic::Wishes],
            ),
            ("DELETE FROM jobs", vec![Topic::Jobs, job(), Topic::Wishes]),
            (
                "INSERT INTO messages (account, peer, outgoing, body) VALUES ('me', 'ann', FALSE, 'hello')",
                vec![Topic::Messages, Topic::MessagesWith("ann".into())],
            ),
            ("UPDATE messages SET read = TRUE", vec![Topic::Messages]),
            (
                "INSERT INTO buddies (account, username, note) VALUES ('me', 'ann', '')",
                vec![Topic::Buddies],
            ),
            ("DELETE FROM buddies", vec![Topic::Buddies]),
            (
                "INSERT INTO interests (account, item, liked) VALUES ('me', 'folk', TRUE)",
                vec![Topic::Interests],
            ),
            (
                "INSERT INTO search_tabs (id, query, lossless, opened_at) VALUES (unhex('00000000000000000000000000000001'), 'album', TRUE, '')",
                vec![Topic::Searches],
            ),
            (
                "UPDATE search_tabs SET pinned = TRUE",
                vec![Topic::Searches, Topic::Search(Uuid::from_u128(1))],
            ),
            (
                "INSERT INTO uploads (username, filename, size, bytes, state) VALUES ('ann', 'a', 1, 1, 'completed')",
                vec![Topic::Sent],
            ),
            ("INSERT INTO totals (name, value) VALUES ('x', 1)", vec![]),
        ];
        for (sql, topics) in writes {
            let written = db.run(move |c| {
                c.execute(sql, [])?;
                Ok(WRITTEN.take())
            });
            assert_eq!(written.await.unwrap(), HashSet::from_iter(topics), "{sql}");
        }
    }
}
