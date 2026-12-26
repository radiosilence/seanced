//! What needs somebody, and what has just happened.
//!
//! What waits is worked out from the database and the session as they are, and is listed for as long as it is so: there is
//! no record of notifications beside them to fall out of step. One task looks again as any of it changes. What is on the
//! list and was not is news, and so are an album filed and this account's name said in a room, which leave nothing to do.
//!
//! News goes to each browser once. One with a page in view is shown a toast, and any other that has asked for it is sent a
//! notification by web push ([`push`]). It is the server that chooses, since a browser withdraws the permission of a site
//! that is sent one and shows nothing.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use slsk_engine::Status;
use tokio::sync::OnceCell;
use tokio::sync::broadcast::error::RecvError;

use crate::App;
use crate::crypto::Sealer;
use crate::db::{self, PushTo};
use crate::jobs::web_client;
use crate::live::{self, Topic, Watched};
use crate::web::routes::chat::{Chat, Kind as With};
use crate::web::routes::index::Downloads;
use crate::web::routes::jobs::id::Job;
use crate::web::routes::search::Search;

pub mod looking;
pub mod push;

use looking::{Browser, Looking};

/// How long something has to have been on the list before it is news. A message that comes to a conversation somebody has
/// open is read in less.
const SETTLED: Duration = Duration::from_millis(1500);
/// How long a page that is opened is still shown a toast for. The kit has one fade after ten seconds.
const FRESH: Duration = Duration::from_secs(12);
/// How long a vendor has to answer.
const VENDOR_ANSWERS: Duration = Duration::from_secs(20);
/// How long before a vendor that did not take one is sent it again.
const SENT_AGAIN: Duration = Duration::from_secs(30);
/// The most of a message that is sent.
const LONGEST: usize = 240;

/// What a notification can be about, for a browser to be sent some and not others.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Message,
    Check,
    Choice,
    Failed,
    Account,
    Wish,
    Filed,
    Mention,
}

impl Kind {
    /// In the order the settings list them.
    pub const ALL: &[Self] = &[
        Self::Message,
        Self::Check,
        Self::Choice,
        Self::Failed,
        Self::Account,
        Self::Wish,
        Self::Filed,
        Self::Mention,
    ];
    /// What a browser is not sent until it asks: nothing waits on these.
    const LEFT_OUT: &[Self] = &[Self::Filed, Self::Mention];

    /// What it is kept as.
    pub fn name(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Check => "check",
            Self::Choice => "choice",
            Self::Failed => "failed",
            Self::Account => "account",
            Self::Wish => "wish",
            Self::Filed => "filed",
            Self::Mention => "mention",
        }
    }

    /// What the settings call it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Message => "private messages",
            Self::Check => "peers waiting for an answer",
            Self::Choice => "albums that need a decision",
            Self::Failed => "albums that failed",
            Self::Account => "signed out of Soulseek",
            Self::Wish => "copies found of a wish",
            Self::Filed => "albums filed",
            Self::Mention => "your name said in a room",
        }
    }
}

/// What can be taken off the list without being dealt with.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Listed {
    /// What a user sent, by their name. It is read.
    Messages,
    /// A job that failed, by its id.
    Job,
    /// A wish that copies were found of, by its id.
    Wish,
}

/// Something that waits, or that happened.
#[derive(Clone, PartialEq, Debug)]
pub struct Notice {
    pub kind: Kind,
    /// Which it is of all there have been, and its element's id.
    pub key: String,
    /// What it is about: a later one takes its place in the browser's own list.
    pub about: String,
    pub title: String,
    pub detail: String,
    pub href: String,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    /// Which it is on the list, if it can be taken off it.
    pub listed: Option<(Listed, String)>,
}

/// What a browser is shown as a toast.
struct News {
    notice: Notice,
    at: Instant,
    /// Those that had a page in view.
    to: Vec<Browser>,
}

#[derive(Clone)]
pub struct Notices(Arc<Inner>);

struct Inner {
    app: Arc<App>,
    http: reqwest::Client,
    looking: Looking,
    waiting: Watched<Vec<Notice>>,
    news: Watched<VecDeque<News>>,
    key: OnceCell<push::Key>,
    /// Held to work out what waits, so that what was read last is what is listed.
    looks: tokio::sync::Mutex<()>,
}

impl Notices {
    pub fn new(app: Arc<App>) -> Self {
        // A browser names where it is reached, so only public hosts, and nowhere that one of them points to.
        let http = web_client()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(VENDOR_ANSWERS)
            .build()
            .expect("HTTP client");
        Self(Arc::new(Inner {
            app,
            http,
            looking: Looking::default(),
            waiting: Watched::default(),
            news: Watched::default(),
            key: OnceCell::new(),
            looks: Default::default(),
        }))
    }

    /// What waits, newest first.
    pub fn waiting(&self) -> Vec<Notice> {
        self.0.waiting.lock().clone()
    }

    pub fn looking(&self) -> &Looking {
        &self.0.looking
    }

    /// The toasts of `browser`.
    pub fn news_for(&self, browser: &Browser) -> Vec<Notice> {
        let news = self.0.news.lock();
        news.iter()
            .filter(|n| n.at.elapsed() < FRESH && n.to.contains(browser))
            .map(|n| n.notice.clone())
            .collect()
    }

    /// The key a browser subscribes with, or none if there can be none: a page is drawn without it.
    pub async fn public_key(&self) -> Option<String> {
        match self.key().await {
            Ok(key) => Some(key.public()),
            Err(e) => {
                tracing::warn!(error = %e, "no key for web push");
                None
            }
        }
    }

    async fn key(&self) -> Result<&push::Key> {
        let Inner { app, key, .. } = &*self.0;
        let sealer = Sealer::new(&app.cfg.seal_key);
        key.get_or_try_init(|| push::Key::of(&app.db, &sealer))
            .await
    }

    /// Follows what waits, and tells of what is new. What waited before the service started is not.
    pub fn follow(&self) {
        let me = self.clone();
        tokio::spawn(async move { me.follow_waiting().await });
        let me = self.clone();
        tokio::spawn(async move { me.follow_mentions().await });
    }

    async fn follow_waiting(&self) {
        let changed = live::listen(&[
            Topic::Account,
            Topic::Jobs,
            Topic::Outcomes,
            Topic::Messages,
            Topic::Wishes,
        ]);
        let app = &self.0.app;
        self.look().await;
        let mut told: HashSet<String> = HashSet::new();
        // What is on the list and was not told of yet, and since when.
        let mut settling: HashMap<String, Instant> = HashMap::new();
        let mut filed = db::event_before(&app.db, app.started)
            .await
            .unwrap_or(i64::MAX);
        loop {
            let waiting = self.waiting();
            let waits = |key: &String| waiting.iter().any(|n| n.key == *key);
            settling.retain(|key, _| waits(key));
            // What became of a job can come to be so again. A message is the same one when its account is back, and a wish is
            // searched for again and again, and finds copies some of the times.
            let is_once = |key: &str| key.starts_with("message-") || key.starts_with("wish-");
            told.retain(|key| is_once(key) || waits(key));
            for notice in &waiting {
                if told.contains(&notice.key) {
                    continue;
                }
                // It waited before the service started, and may only be listed once its account signs in.
                if notice.kind != Kind::Account && notice.at.is_none_or(|at| at < app.started) {
                    told.insert(notice.key.clone());
                    continue;
                }
                let since = settling.entry(notice.key.clone());
                if since.or_insert_with(Instant::now).elapsed() >= SETTLED {
                    settling.remove(&notice.key);
                    told.insert(notice.key.clone());
                    self.tell(notice.clone()).await;
                }
            }
            match db::filed_since(&app.db, filed).await {
                Ok(albums) => {
                    for (event, job, title) in albums {
                        filed = event;
                        self.tell(Notice {
                            kind: Kind::Filed,
                            key: format!("filed-{event}"),
                            about: format!("job-{job}"),
                            title,
                            detail: "Filed in the library.".into(),
                            href: Job::at(job).to_string(),
                            at: None,
                            listed: None,
                        })
                        .await;
                    }
                }
                Err(e) => tracing::warn!(error = %e, "could not read what was filed"),
            }
            let settled = settling.values().min().map(|since| *since + SETTLED);
            tokio::select! {
                () = changed.notified() => {}
                () = until(settled) => {}
            }
            self.look().await;
        }
    }

    async fn follow_mentions(&self) {
        let mut mentions = self.0.app.social.mentions();
        for n in 0u64.. {
            let said = match mentions.recv().await {
                Ok(said) => said,
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return,
            };
            self.tell(Notice {
                kind: Kind::Mention,
                key: format!("mention-{n}"),
                about: format!("room-{}", said.room),
                title: format!("{} in {}", said.line.username, said.room),
                detail: said.line.message,
                href: Chat::with(With::Room, &said.room).to_string(),
                at: Some(said.line.at),
                listed: None,
            })
            .await;
        }
    }

    /// Works out what waits. What cannot be read leaves the list as it was.
    pub async fn look(&self) {
        let _looks = self.0.looks.lock().await;
        let app = &self.0.app;
        let engine = app.session.engine();
        let account = engine.map(|e| e.username());
        let found = match db::waiting(&app.db, account).await {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(error = %e, "could not read what waits");
                return;
            }
        };
        // One that another copy is being looked for has not failed yet.
        let jobs = found.jobs.into_iter();
        let jobs = jobs.filter(|j| j.status != "failed" || !app.jobs.is_moving(j.id));
        let mut others: Vec<_> = found
            .messages
            .into_iter()
            .map(|m| {
                let asked = app.social.is_asked(&m.peer, &m.body);
                of_messages(m, asked)
            })
            .chain(jobs.map(of_job))
            .chain(found.wishes.into_iter().map(of_wish))
            .collect();
        others.sort_by_key(|n| std::cmp::Reverse(n.at));
        // First, as nothing else goes on until it is dealt with.
        let account = engine.and_then(|e| of_account(&e.status().borrow()));
        let waiting: Vec<_> = account.into_iter().chain(others).collect();
        self.0.waiting.write(|was| {
            let differs = *was != waiting;
            *was = waiting;
            differs.then_some(Topic::Notices)
        });
    }

    async fn tell(&self, notice: Notice) {
        // A toast that was dismissed or faded stays so on its page, so one of the same thing again is another.
        let shown = Notice {
            key: format!("{}-{}", notice.key, chrono::Utc::now().timestamp_millis()),
            ..notice.clone()
        };
        self.0.news.write(|news| {
            let to = self.0.looking.now();
            let told = !to.is_empty();
            news.retain(|n| n.at.elapsed() < FRESH && n.notice.about != shown.about);
            news.push_back(News {
                notice: shown,
                at: Instant::now(),
                to,
            });
            told.then_some(Topic::News)
        });
        let all = match db::push_to_all(&self.0.app.db).await {
            Ok(all) => all,
            Err(e) => {
                tracing::warn!(error = %e, "could not read who is sent notifications");
                return;
            }
        };
        let kind = notice.kind.name();
        for to in all {
            if to.without.iter().any(|name| name == kind) {
                continue;
            }
            let (me, notice) = (self.clone(), notice.clone());
            tokio::spawn(async move {
                if let Err(e) = me.reach(&to, &notice).await {
                    tracing::warn!(error = %e, "could not send a notification");
                }
            });
        }
    }

    /// Sends `notice` to a browser unless a page of it is in view. One that a vendor does not take is sent
    /// once more: what waits is still on the list.
    async fn reach(&self, to: &PushTo, notice: &Notice) -> Result<()> {
        let browser = Browser(to.browser.as_slice().into());
        if !self.0.looking.has_left(&browser).await {
            return Ok(());
        }
        if let push::Sent::Later(why) = self.send(to, notice).await? {
            tracing::warn!(why, "a notification was not taken; sending it once more");
            tokio::time::sleep(SENT_AGAIN).await;
            // It may have been stopped since, or no longer be sent these.
            let all = db::push_to_all(&self.0.app.db).await?;
            let kind = notice.kind.name();
            let still = |now: &&PushTo| {
                now.endpoint == to.endpoint && !now.without.iter().any(|name| name == kind)
            };
            let Some(to) = all.iter().find(still) else {
                return Ok(());
            };
            if let push::Sent::Later(why) = self.send(to, notice).await? {
                anyhow::bail!("not taken: {why}");
            }
        }
        Ok(())
    }

    /// Sends a notification to one browser. A subscription that has ended is forgotten.
    pub async fn send(&self, to: &PushTo, notice: &Notice) -> Result<push::Sent> {
        let payload = serde_json::json!({
            "title": shortened(&notice.title),
            "body": shortened(&notice.detail),
            "tag": notice.about,
            "href": notice.href,
        });
        let (key, payload) = (self.key().await?, payload.to_string());
        let sent = push::send(&self.0.http, key, to, payload.as_bytes()).await?;
        if sent == push::Sent::Gone {
            db::drop_push(&self.0.app.db, to.endpoint.clone()).await?;
            tracing::info!(browser = to.name, "a browser no longer takes notifications");
        }
        Ok(sent)
    }

    /// Has `browser` be sent notifications from now on: of all but [`Kind::LEFT_OUT`], or as it was if it is known.
    pub async fn subscribe(
        &self,
        browser: &Browser,
        name: String,
        endpoint: String,
        p256dh: Vec<u8>,
        auth: Vec<u8>,
    ) -> Result<()> {
        let without = Kind::LEFT_OUT.iter().map(|k| k.name().to_string());
        let to = PushTo {
            endpoint,
            name,
            browser: browser.0.to_vec(),
            p256dh,
            auth,
            without: without.collect(),
        };
        db::keep_push(&self.0.app.db, to).await?;
        Ok(())
    }

    pub async fn dismiss(&self, what: Listed, which: &str) -> Result<()> {
        let app = &self.0.app;
        match what {
            Listed::Messages => app.social.mark_read(which).await?,
            Listed::Job => db::dismiss_failed(&app.db, which.parse()?).await?,
            Listed::Wish => db::dismiss_wish(&app.db, which.parse()?).await?,
        }
        self.look().await;
        Ok(())
    }
}

async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

/// `check` is whether the latest is a check that was left for a person ([`crate::social`]).
fn of_messages(m: db::UnreadFrom, check: bool) -> Notice {
    let peer = &m.peer;
    let title = match m.count {
        _ if check => format!("{peer} may be waiting for an answer"),
        1 => format!("Message from {peer}"),
        n => format!("{n} messages from {peer}"),
    };
    Notice {
        kind: if check { Kind::Check } else { Kind::Message },
        key: format!("message-{}", m.latest),
        about: format!("message-{peer}"),
        title,
        detail: m.body,
        href: Chat::with(With::Pm, peer).to_string(),
        at: Some(m.at),
        listed: Some((Listed::Messages, m.peer)),
    }
}

fn of_job(job: db::Undecided) -> Notice {
    let (kind, detail, listed) = match job.status.as_str() {
        "review" => (Kind::Choice, "Needs a choice of release.".into(), None),
        "suspect" => (
            Kind::Choice,
            job.error
                .unwrap_or_else(|| "Its quality needs checking.".into()),
            None,
        ),
        _ => (
            Kind::Failed,
            job.error.unwrap_or_else(|| "The download failed.".into()),
            Some((Listed::Job, job.id.to_string())),
        ),
    };
    Notice {
        kind,
        key: format!("{}-{}", job.status, job.id),
        about: format!("job-{}", job.id),
        title: job.title,
        detail,
        href: Job::at(job.id).to_string(),
        at: Some(job.at),
        listed,
    }
}

fn of_wish(wish: db::Found) -> Notice {
    let detail = match wish.copies {
        1 => "1 copy found.".into(),
        n => format!("{n} copies found."),
    };
    Notice {
        kind: Kind::Wish,
        key: format!("wish-{}", wish.id),
        about: format!("wish-{}", wish.id),
        href: Search::at()
            .q(vec![wish.query.clone()])
            .lossless(if wish.lossless { "on" } else { "" })
            .to_string(),
        title: wish.query,
        detail,
        at: wish.at,
        listed: Some((Listed::Wish, wish.id.to_string())),
    }
}

/// A connection that was only lost is made again by itself.
fn of_account(status: &Status) -> Option<Notice> {
    let (key, detail) = match status {
        Status::Displaced => (
            "displaced",
            "Another client signed in with this account.".to_string(),
        ),
        Status::Rejected { reason } => ("rejected", format!("The server refused it: {reason}")),
        _ => return None,
    };
    Some(Notice {
        kind: Kind::Account,
        key: format!("account-{key}"),
        about: "account".into(),
        title: "Signed out of Soulseek".into(),
        detail,
        href: Downloads::at().to_string(),
        at: None,
        listed: None,
    })
}

/// As much of `text` as a notification has room for. What is sent has a limit in bytes ([`push::LONGEST`]), and a character
/// written as JSON can take six.
fn shortened(text: &str) -> String {
    match text.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}
