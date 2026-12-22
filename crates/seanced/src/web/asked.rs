//! Questions a page asks a peer or the server, owned here rather than by
//! the page. A question is asked once however many pages want its answer at
//! the same moment, and the answer, a refusal included, is remembered for a
//! while: an open page is drawn again several times a second at worst, and
//! none of that may ask a peer again. An answer arriving announces
//! [`Topic::Peers`], which is how the pages that show it learn of it.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::live::Topic;

/// An answer, or why there is none.
pub(super) type Outcome<V> = Result<V, String>;

/// When an answer lapses.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Lapse {
    /// So long after it came. While it is asked again, a good one stands.
    Aged,
    /// So long after a page last showed it, so one left open neither loses
    /// what it shows nor asks for it twice.
    Unseen,
}

/// What is known of one question.
struct Known<V> {
    asking: bool,
    answer: Option<Answer<V>>,
}

struct Answer<V> {
    came: Instant,
    seen: Instant,
    outcome: Outcome<V>,
}

/// The questions of one kind, by whom they are about.
pub(super) struct Asked<V> {
    known: parking_lot::Mutex<HashMap<String, Known<V>>>,
    lapse: Lapse,
    /// How long an answer stands before the question may be asked again.
    keep: Duration,
    /// How long a refusal stands: shorter, as a peer may come back.
    keep_refused: Duration,
    /// The most answers remembered; the oldest go first.
    most: usize,
}

impl<V: Clone + Send + 'static> Asked<V> {
    pub(super) fn new(lapse: Lapse, keep: Duration, keep_refused: Duration, most: usize) -> Self {
        Self {
            known: Default::default(),
            lapse,
            keep,
            keep_refused,
            most,
        }
    }

    fn since(&self, answer: &Answer<V>) -> Instant {
        match self.lapse {
            Lapse::Aged => answer.came,
            Lapse::Unseen => answer.seen,
        }
    }

    fn fresh(&self, answer: &Answer<V>) -> bool {
        let keep = if answer.outcome.is_ok() {
            self.keep
        } else {
            self.keep_refused
        };
        self.since(answer).elapsed() < keep
    }

    /// The answer as it stands: `None` when it was never asked, has lapsed, or
    /// is asked with nothing good to show meanwhile.
    pub(super) fn answer(&self, key: &str) -> Option<Outcome<V>> {
        let mut known = self.known.lock();
        let Known { asking, answer } = known.get_mut(key)?;
        let answer = answer.as_mut()?;
        if !self.fresh(answer) && !(*asking && answer.outcome.is_ok()) {
            return None;
        }
        answer.seen = Instant::now();
        Some(answer.outcome.clone())
    }

    /// Ask with `work`, unless the question is in flight or its answer
    /// stands.
    pub(super) fn ask<F>(self: &Arc<Self>, key: &str, work: F)
    where
        F: Future<Output = Outcome<V>> + Send + 'static,
    {
        {
            let mut known = self.known.lock();
            let known = known.entry(key.to_string()).or_insert(Known {
                asking: false,
                answer: None,
            });
            if known.asking || known.answer.as_ref().is_some_and(|a| self.fresh(a)) {
                return;
            }
            known.asking = true;
        }
        let (asked, key) = (self.clone(), key.to_string());
        tokio::spawn(async move {
            let outcome = work.await;
            asked.settle(key, outcome);
        });
    }

    /// Forget the answer, so the pages showing it ask again; one in flight
    /// stands.
    pub(super) fn forget(&self, key: &str) {
        {
            let mut known = self.known.lock();
            if known.get(key).is_none_or(|k| k.asking) {
                return;
            }
            known.remove(key);
        }
        crate::live::changed(Topic::Peers);
    }

    fn settle(&self, key: String, outcome: Outcome<V>) {
        {
            let mut known = self.known.lock();
            known.retain(|_, k| k.asking || k.answer.as_ref().is_some_and(|a| self.fresh(a)));
            known.remove(&key);
            while known.len() >= self.most {
                let oldest = known
                    .iter()
                    .filter(|(_, k)| !k.asking)
                    .filter_map(|(key, k)| Some((key.clone(), self.since(k.answer.as_ref()?))))
                    .min_by_key(|(_, at)| *at);
                let Some((oldest, _)) = oldest else { break };
                known.remove(&oldest);
            }
            let now = Instant::now();
            let answer = Answer {
                came: now,
                seen: now,
                outcome,
            };
            known.insert(
                key,
                Known {
                    asking: false,
                    answer: Some(answer),
                },
            );
        }
        crate::live::changed(Topic::Peers);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::{Asked, Lapse};

    #[tokio::test]
    async fn a_question_is_asked_once_and_its_refusal_remembered() {
        let asked = Arc::new(Asked::<u32>::new(
            Lapse::Aged,
            Duration::from_secs(60),
            Duration::from_secs(60),
            4,
        ));
        static TIMES: AtomicUsize = AtomicUsize::new(0);
        let work = || async {
            TIMES.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            Err("offline".to_string())
        };
        asked.ask("ann", work());
        asked.ask("ann", work());
        assert_eq!(asked.answer("ann"), None);
        tokio::time::sleep(Duration::from_millis(100)).await;
        asked.ask("ann", work());
        assert_eq!(TIMES.load(Ordering::SeqCst), 1);
        assert_eq!(asked.answer("ann"), Some(Err("offline".into())));
        asked.forget("ann");
        assert_eq!(asked.answer("ann"), None);
    }

    #[tokio::test]
    async fn only_the_latest_answers_are_kept() {
        let asked = Arc::new(Asked::<u32>::new(
            Lapse::Aged,
            Duration::from_secs(60),
            Duration::from_secs(60),
            2,
        ));
        for (n, user) in ["first", "second", "third"].into_iter().enumerate() {
            asked.ask(user, async move { Ok(n as u32) });
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(asked.answer("first"), None);
        assert_eq!(asked.answer("third"), Some(Ok(2)));
    }

    /// Asks `asked` about "ann" each 20 ms for `times`, as an open page drawn
    /// again would, and says how often that reached her and whether an answer
    /// was ever missing once there had been one.
    async fn watched(lapse: Lapse, times: usize) -> (usize, bool) {
        let keep = Duration::from_millis(100);
        let asked = Arc::new(Asked::<u32>::new(lapse, keep, keep, 4));
        let reached = Arc::new(AtomicUsize::new(0));
        let (mut had, mut lost) = (false, false);
        for _ in 0..times {
            let count = reached.clone();
            asked.ask("ann", async move {
                count.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(5)).await;
                Ok(1)
            });
            let answer = asked.answer("ann");
            lost |= had && answer.is_none();
            had |= answer.is_some();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (reached.load(Ordering::SeqCst), lost)
    }

    #[tokio::test]
    async fn an_open_page_keeps_its_answer_and_asks_a_peer_once() {
        assert_eq!(watched(Lapse::Unseen, 20).await, (1, false));
        let (reached, lost) = watched(Lapse::Aged, 20).await;
        assert!(reached > 1, "an old answer is asked for again");
        assert!(!lost, "and stands meanwhile");
    }
}
