//! Questions a page asks a peer or the server, owned here rather than by
//! the page. A question is asked once however many pages want its answer at
//! the same moment, and the answer, a refusal included, is remembered for a
//! while: an open page is drawn again several times a second at worst, and
//! none of that may ask a peer again. An answer arriving announces
//! [`Topic::Peer`], which is how the pages that show it learn of it.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::live::{Topic, Watched};

/// An answer, or why there is none.
pub(in crate::web) type Outcome<V> = Result<V, String>;

/// When an answer lapses.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::web) enum Lapse {
    /// So long after it came. While it is asked again, a good one stands.
    Aged,
    /// So long after a page last showed it, so one left open neither loses
    /// what it shows nor asks for it twice. A good one is given up only for
    /// another: a peer who has since gone still shared what they did.
    Unseen,
}

/// How lately an answer has been seen if a page is showing it: an open page is
/// drawn again at least once a minute.
const SHOWN: Duration = Duration::from_secs(90);

/// What is known of one question.
struct Known<V> {
    asking: bool,
    answer: Option<Answer<V>>,
}

struct Answer<V> {
    came: Instant,
    /// When a page last showed it, if one has.
    seen: Option<Instant>,
    outcome: Outcome<V>,
}

/// The questions of one kind, by whom they are about.
pub(in crate::web) struct Asked<V> {
    known: Watched<HashMap<String, Known<V>>>,
    lapse: Lapse,
    /// How long an answer stands before the question may be asked again.
    keep: Duration,
    /// How long a refusal stands: shorter, as a peer may come back.
    keep_refused: Duration,
    /// The most answers remembered, save those a page is showing; the oldest go
    /// first.
    most: usize,
}

impl<V: Clone + Send + 'static> Asked<V> {
    pub(in crate::web) fn new(
        lapse: Lapse,
        keep: Duration,
        keep_refused: Duration,
        most: usize,
    ) -> Self {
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
            Lapse::Unseen => answer.seen.unwrap_or(answer.came),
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
    pub(in crate::web) fn answer(&self, key: &str) -> Option<Outcome<V>> {
        let mut known = self.known.lock();
        let Known { asking, answer } = known.get_mut(key)?;
        let answer = answer.as_mut()?;
        if !self.fresh(answer) && !(*asking && answer.outcome.is_ok()) {
            return None;
        }
        answer.seen = Some(Instant::now());
        Some(answer.outcome.clone())
    }

    /// Ask with `work`, unless the question is in flight or its answer
    /// stands.
    pub(in crate::web) fn ask<F>(self: &Arc<Self>, key: &str, work: F)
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
    pub(in crate::web) fn forget(&self, key: &str) {
        self.known.write(|known| {
            if known.get(key)?.asking {
                return None;
            }
            known.remove(key);
            Some(Topic::Peer(key.to_string()))
        });
    }

    fn settle(&self, key: String, outcome: Outcome<V>) {
        self.known.write(|known| {
            let about = Topic::Peer(key.clone());
            known.retain(|_, k| {
                let stands = |a: &Answer<V>| {
                    self.fresh(a) || self.lapse == Lapse::Unseen && a.outcome.is_ok()
                };
                k.asking || k.answer.as_ref().is_some_and(stands)
            });
            let before = known.remove(&key).and_then(|k| k.answer);
            let outcome = match before {
                Some(before)
                    if self.lapse == Lapse::Unseen
                        && outcome.is_err()
                        && before.outcome.is_ok() =>
                {
                    before.outcome
                }
                _ => outcome,
            };
            while known.len() >= self.most {
                let oldest = known
                    .iter()
                    .filter(|(_, k)| !k.asking)
                    .filter_map(|(key, k)| Some((key, k.answer.as_ref()?)))
                    .filter(|(_, a)| a.seen.is_none_or(|seen| seen.elapsed() > SHOWN))
                    .map(|(key, a)| (key.clone(), self.since(a)))
                    .min_by_key(|(_, at)| *at);
                let Some((oldest, _)) = oldest else { break };
                known.remove(&oldest);
            }
            let answer = Answer {
                came: Instant::now(),
                seen: None,
                outcome,
            };
            known.insert(
                key,
                Known {
                    asking: false,
                    answer: Some(answer),
                },
            );
            [about]
        });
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

    #[tokio::test]
    async fn what_pages_are_showing_is_not_given_up_for_another() {
        let minute = Duration::from_secs(60);
        let asked = Arc::new(Asked::<u32>::new(Lapse::Unseen, minute, minute, 2));
        for user in ["first", "second", "third"] {
            asked.ask(user, async { Ok(1) });
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert_eq!(asked.answer(user), Some(Ok(1)));
        }
        assert_eq!(asked.answer("first"), Some(Ok(1)));
    }

    #[tokio::test]
    async fn a_peer_who_has_gone_leaves_what_they_said() {
        let keep = Duration::from_millis(30);
        let asked = Arc::new(Asked::<u32>::new(Lapse::Unseen, keep, keep, 2));
        let gone = || async { Err("offline".to_string()) };
        asked.ask("ann", async { Ok(1) });
        tokio::time::sleep(Duration::from_millis(100)).await;
        asked.ask("bob", async { Ok(2) });
        tokio::time::sleep(Duration::from_millis(20)).await;
        asked.ask("ann", gone());
        assert_eq!(asked.answer("ann"), Some(Ok(1)), "while she is asked");
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(
            asked.answer("ann"),
            Some(Ok(1)),
            "and once she is not there"
        );
        asked.forget("ann");
        asked.ask("ann", gone());
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(
            asked.answer("ann"),
            Some(Err("offline".into())),
            "refreshed"
        );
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
