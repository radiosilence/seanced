use slsk_engine::slsk_proto::peer::SearchResponse;
use std::sync::Arc;
use std::time::Duration;

use crate::live::{self, Topic};

/// How long one search's answers stand in for another of the same words.
/// Every search is relayed to thousands of peers; an agent rephrasing,
/// retrying, or re-filtering within minutes, or a page opened again, gets
/// what the network already said.
const SEARCH_REUSE: Duration = Duration::from_secs(600);

/// The most peers' answers one search keeps.
const MOST_RESPONSES: usize = 1000;

/// What a search has heard so far.
#[derive(Clone, Default)]
pub(crate) struct Heard {
    /// Each response shared, so a snapshot each second copies pointers.
    pub responses: Arc<Vec<Arc<SearchResponse>>>,
    /// It has stopped listening, or could not be sent.
    pub done: bool,
    /// When it stopped.
    pub finished: Option<chrono::DateTime<chrono::Utc>>,
    /// Why it could not be sent.
    pub error: Option<Arc<str>>,
}

/// The network's answers to `query`, from the last ten minutes if anything
/// asked it, else from a new search listening `wait` seconds (1 to 30).
pub(crate) async fn responses(
    engine: &slsk_engine::Engine,
    query: &str,
    wait: u64,
) -> anyhow::Result<Arc<Vec<Arc<SearchResponse>>>> {
    let mut heard = listen(engine, query, wait);
    let heard = heard.wait_for(|h| h.done).await?;
    match &heard.error {
        Some(e) => Err(anyhow::anyhow!("{e}")),
        None => Ok(unbanned(engine, &heard.responses)),
    }
}

/// The answers without those from peers banned since they arrived: answers
/// are reused for minutes, and a ban made meanwhile still counts.
pub(crate) fn unbanned(
    engine: &slsk_engine::Engine,
    responses: &Arc<Vec<Arc<SearchResponse>>>,
) -> Arc<Vec<Arc<SearchResponse>>> {
    if responses.iter().all(|r| !engine.is_banned(&r.username)) {
        return responses.clone();
    }
    Arc::new(
        responses
            .iter()
            .filter(|r| !engine.is_banned(&r.username))
            .cloned()
            .collect(),
    )
}

/// A search: when it was asked for, how long it listens, and what it has
/// heard.
type Search = (
    tokio::time::Instant,
    u64,
    tokio::sync::watch::Receiver<Heard>,
);

/// Searches by their words, lowercased.
static SEARCHES: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, Search>>,
> = std::sync::LazyLock::new(Default::default);

/// Drop the finished answers to `query`, so the next search of those words
/// asks the network again rather than reusing them. One still listening is
/// left to be joined.
pub(crate) fn forget_answers(query: &str) {
    SEARCHES
        .lock()
        .retain(|key, (_, _, heard)| key != &query.trim().to_lowercase() || !heard.borrow().done);
}

/// The answers to `query` as they arrive. A search of the same words from
/// the last ten minutes, finished, still listening or still waiting its
/// turn, is joined rather than sent again, so a page reopened mid-search
/// spends nothing.
pub(crate) fn listen(
    engine: &slsk_engine::Engine,
    query: &str,
    wait: u64,
) -> tokio::sync::watch::Receiver<Heard> {
    let engine = engine.clone();
    let words = query.to_string();
    hear(query, wait, move || async move {
        engine.pace().await?;
        Ok(engine.search(&words)?)
    })
}

/// A search of `query` whose answers are those sent to `answers`.
#[cfg(all(test, unix))]
pub(crate) fn hear_from(
    query: &str,
    wait: u64,
    answers: tokio::sync::mpsc::Receiver<SearchResponse>,
) {
    hear(query, wait, move || async move { Ok(answers) });
}

/// What a search of `query` has heard, without sending another: `None` when
/// those words were not searched for lately.
pub(crate) fn heard(query: &str) -> Option<Heard> {
    let key = query.trim().to_lowercase();
    let searches = SEARCHES.lock();
    let (_, _, heard) = searches.get(&key)?;
    Some(heard.borrow().clone())
}

/// Registers the search before it is paced, under the same lock as the
/// look-up, and paces and listens in a task of its own: two callers of the
/// same words, or a caller that goes away while the search waits its turn,
/// never send it twice.
fn hear<F, Fut>(query: &str, wait: u64, start: F) -> tokio::sync::watch::Receiver<Heard>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = anyhow::Result<tokio::sync::mpsc::Receiver<SearchResponse>>>
        + Send,
{
    use tokio::sync::watch;
    use tokio::time::Instant;
    // Answers stand in for ten minutes from when the listening ended. A
    // search whose task ended without finishing, as a panic does, answers
    // nobody and is replaced.
    let fresh = |at: &Instant, listens: u64, heard: &watch::Receiver<Heard>| {
        at.elapsed() < SEARCH_REUSE + Duration::from_secs(listens)
            && (heard.has_changed().is_ok() || heard.borrow().done)
    };
    let key = query.trim().to_lowercase();
    let wait = wait.clamp(1, 30);
    let (tx, heard) = watch::channel(Heard::default());
    {
        let mut searches = SEARCHES.lock();
        // A shorter listen hears fewer peers, so it stands in only for one
        // as short or shorter.
        if let Some((at, listens, heard)) = searches.get(&key)
            && fresh(at, *listens, heard)
            && *listens >= wait
        {
            return heard.clone();
        }
        searches.retain(|_, (at, listens, heard)| fresh(at, *listens, heard));
        searches.insert(key.clone(), (Instant::now(), wait, heard.clone()));
    }
    // It listens to the end whoever is still watching: what it hears is
    // kept for the next page or caller that asks.
    tokio::spawn(async move {
        let forget = || {
            let mut searches = SEARCHES.lock();
            if searches
                .get(&key)
                .is_some_and(|(_, _, h)| h.same_channel(&tx.subscribe()))
            {
                searches.remove(&key);
            }
        };
        let mut rx = match start().await {
            Ok(rx) => rx,
            Err(e) => {
                // Not kept: the next caller may find the budget or the
                // connection back.
                forget();
                tx.send_replace(Heard {
                    done: true,
                    finished: Some(chrono::Utc::now()),
                    error: Some(format!("{e:#}").into()),
                    ..Default::default()
                });
                live::changed([Topic::Heard(key.clone())]);
                return;
            }
        };
        let deadline = Instant::now() + Duration::from_secs(wait);
        let mut responses = Vec::new();
        let mut open = true;
        loop {
            let tick = (Instant::now() + Duration::from_secs(1)).min(deadline);
            let before = responses.len();
            while open {
                match tokio::time::timeout_at(tick, rx.recv()).await {
                    Ok(Some(r)) => {
                        responses.push(Arc::new(r));
                        // Enough to choose from: the rest would only grow
                        // what every watcher is sent each second.
                        if responses.len() >= MOST_RESPONSES {
                            open = false;
                        }
                    }
                    Ok(None) => open = false,
                    Err(_) => break,
                }
            }
            let done = !open || Instant::now() >= deadline;
            // Silence is not kept: it is as likely a connection that had
            // not settled as a network without the album.
            if done && responses.is_empty() {
                forget();
            }
            if done || responses.len() > before {
                tx.send_replace(Heard {
                    responses: Arc::new(responses.clone()),
                    done,
                    finished: done.then(chrono::Utc::now),
                    error: None,
                });
                live::changed([Topic::Heard(key.clone())]);
            }
            if done {
                break;
            }
        }
    });
    heard
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn answer(username: &str) -> SearchResponse {
        SearchResponse {
            username: username.into(),
            token: 1,
            files: Vec::new(),
            slot_free: true,
            avg_speed: 0,
            queue_length: 0,
            private_files: Vec::new(),
        }
    }

    /// A search that waits its turn, then answers once, counting how often
    /// it is sent.
    fn search(
        query: &str,
        wait: u64,
        sent: &Arc<AtomicUsize>,
    ) -> tokio::sync::watch::Receiver<Heard> {
        let sent = sent.clone();
        hear(query, wait, move || async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            sent.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            tx.send(answer("peer")).await?;
            Ok(rx)
        })
    }

    async fn finished(heard: &mut tokio::sync::watch::Receiver<Heard>) -> Heard {
        heard.wait_for(|h| h.done).await.unwrap().clone()
    }

    #[tokio::test(start_paused = true)]
    async fn the_same_words_join_the_earlier_search() {
        let sent = Arc::new(AtomicUsize::new(0));
        let mut first = search("Reuse Test", 2, &sent);
        // Asked again while the first waits its turn, as a page reopened
        // mid-search does, from a caller that then goes away, and once it
        // has finished.
        let mut during = search(" reuse test", 2, &sent);
        drop(search("reuse test", 2, &sent));
        finished(&mut first).await;
        let mut after = search("REUSE TEST", 2, &sent);
        assert_eq!(sent.load(Ordering::SeqCst), 1);
        for heard in [&mut during, &mut after] {
            assert_eq!(finished(heard).await.responses.len(), 1);
        }
        // A longer listen, or one after the reuse window, searches again.
        finished(&mut search("reuse test", 5, &sent)).await;
        assert_eq!(sent.load(Ordering::SeqCst), 2);
        tokio::time::advance(SEARCH_REUSE + Duration::from_secs(5)).await;
        finished(&mut search("reuse test", 5, &sent)).await;
        assert_eq!(sent.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn silence_and_failures_are_not_kept() {
        let sent = Arc::new(AtomicUsize::new(0));
        let quiet = |sent: Arc<AtomicUsize>| {
            move || async move {
                sent.fetch_add(1, Ordering::SeqCst);
                let (_tx, rx) = tokio::sync::mpsc::channel(1);
                Ok(rx)
            }
        };
        finished(&mut hear("nobody has this", 1, quiet(sent.clone()))).await;
        finished(&mut hear("nobody has this", 1, quiet(sent.clone()))).await;
        assert_eq!(sent.load(Ordering::SeqCst), 2);

        let refused = finished(&mut hear("over budget", 1, || async {
            anyhow::bail!("no searches left this hour")
        }))
        .await;
        assert_eq!(refused.error.as_deref(), Some("no searches left this hour"));
        finished(&mut hear("over budget", 1, quiet(sent.clone()))).await;
        assert_eq!(sent.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_search_whose_task_died_is_replaced() {
        let sent = Arc::new(AtomicUsize::new(0));
        let mut dead = hear("panics", 1, || async {
            if true {
                panic!("search task died");
            }
            Ok(tokio::sync::mpsc::channel(1).1)
        });
        assert!(dead.wait_for(|h| h.done).await.is_err());
        let heard = finished(&mut search("panics", 1, &sent)).await;
        assert_eq!(sent.load(Ordering::SeqCst), 1);
        assert_eq!(heard.responses.len(), 1);
    }
}
