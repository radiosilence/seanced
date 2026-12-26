//! Which browsers have a page in view.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use askama_datastar::Pace;
use axum::body::Body;
use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;
use futures_util::StreamExt as _;
use futures_util::stream::poll_fn;
use parking_lot::Mutex;
use tokio::time::{Instant, sleep_until};

use crate::web::Visitor;

/// A browser, by the sign-in it has: the hash that the session is kept under.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Browser(pub Arc<[u8]>);

/// Enough of it to tell it from the last.
impl fmt::Display for Browser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .take(8)
            .try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// How long a browser still counts after its last page let go: a page does as it is left for another, and once a minute to
/// connect again.
const LINGERS: Duration = Duration::from_secs(2);

/// Which browsers have a page followed. A page lets go of its stream as its tab is hidden and has it back as it is shown,
/// so one that is followed is in view.
#[derive(Clone, Default)]
pub struct Looking(Arc<Mutex<HashMap<Browser, Pages>>>);

struct Pages {
    open: usize,
    /// When the last one let go, if none is open.
    closed: Instant,
    /// When the browser last opened one or let go of one. It does neither if its connection is lost: a stream that has run
    /// for as long as one may ends by itself.
    heard: Instant,
}

impl Pages {
    fn count(&self) -> bool {
        self.open > 0 || self.closed.elapsed() < LINGERS
    }
}

/// How long until a browser that is there is heard from: a page it follows has to connect again by then.
fn heard_within() -> Duration {
    Pace::default().lifetime + LINGERS * 2
}

/// Counts the browser that follows a page for as long as it does. One that a page is only loaded for may never show it.
pub async fn counted(s: Visitor, request: Request, next: Next) -> Response {
    let follows = request.headers().contains_key("last-event-id");
    let answer = next.run(request).await;
    if !follows || !answer.status().is_success() {
        return answer;
    }
    let looking = s.notices.looking().clone();
    answer.map(|body| looking.count(s.browser, body))
}

impl Looking {
    /// Counts a page of `browser` until `body`, which is what it follows, is over or let go of.
    fn count(&self, browser: Browser, body: Body) -> Body {
        let mut held = self.open(browser);
        let mut body = body.into_data_stream();
        Body::from_stream(poll_fn(move |cx| {
            // All of it, and not only the field: it counts until this is dropped.
            let held = &mut held;
            let next = body.poll_next_unpin(cx);
            held.ran_out |= matches!(next, Poll::Ready(None));
            next
        }))
    }

    fn open(&self, browser: Browser) -> Held {
        let now = Instant::now();
        let mut looking = self.0.lock();
        looking.retain(|_, pages| pages.count() || pages.closed.elapsed() < heard_within());
        let pages = looking.entry(browser.clone()).or_insert(Pages {
            open: 0,
            closed: now,
            heard: now,
        });
        pages.open += 1;
        pages.heard = now;
        drop(looking);
        Held {
            looking: self.clone(),
            browser,
            ran_out: false,
        }
    }

    /// Whether `browser` has no page in view. For one that has just let go of its last, this waits to see if another
    /// follows.
    pub async fn has_left(&self, browser: &Browser) -> bool {
        loop {
            let closed = match self.0.lock().get(browser) {
                Some(pages) if pages.open > 0 => return false,
                Some(pages) if pages.count() => pages.closed,
                _ => return true,
            };
            sleep_until(closed + LINGERS).await;
        }
    }

    /// Whether the connection of `browser`, which had a page in view, was lost by `since`, so that what the page was sent
    /// from then on went nowhere. This waits for as long as it may take to hear from one that is there.
    pub async fn is_lost(&self, browser: &Browser, since: Instant) -> bool {
        sleep_until(since + heard_within()).await;
        let looking = self.0.lock();
        looking
            .get(browser)
            .is_none_or(|pages| pages.heard <= since)
    }

    /// Those that have a page in view, or had one a moment ago.
    pub fn now(&self) -> Vec<Browser> {
        let looking = self.0.lock();
        let counted = looking.iter().filter(|(_, pages)| pages.count());
        counted.map(|(browser, _)| browser.clone()).collect()
    }
}

struct Held {
    looking: Looking,
    browser: Browser,
    /// It ended by itself, and not as the browser let go of it.
    ran_out: bool,
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(pages) = self.looking.0.lock().get_mut(&self.browser) {
            pages.open -= 1;
            pages.closed = Instant::now();
            if !self.ran_out {
                pages.heard = pages.closed;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use futures_util::stream;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_browser_looks_while_any_page_of_it_is_followed_and_a_moment_more() {
        let looking = Looking::default();
        let ann = Browser([1].as_slice().into());
        assert!(looking.has_left(&ann).await);

        let (first, second) = (looking.open(ann.clone()), looking.open(ann.clone()));
        drop(first);
        assert!(!looking.has_left(&ann).await);
        drop(second);
        assert_eq!(looking.now(), std::slice::from_ref(&ann));
        assert!(looking.has_left(&ann).await);
        assert_eq!(looking.now(), []);

        // On its way to another page.
        drop(looking.open(ann.clone()));
        let (left, _next) = tokio::join!(looking.has_left(&ann), async {
            tokio::time::sleep(LINGERS / 4).await;
            looking.open(ann.clone())
        });
        assert!(!left);
    }

    /// Follows a page for as long as one may be.
    async fn follow(looking: &Looking, browser: &Browser) {
        let lasts = stream::once(async {
            tokio::time::sleep(Pace::default().lifetime).await;
            Ok::<_, Infallible>("over")
        });
        let body = looking.count(browser.clone(), Body::from_stream(lasts));
        axum::body::to_bytes(body, 10).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn one_that_is_not_heard_from_again_was_lost() {
        let looking = Looking::default();
        let ann = Browser([1].as_slice().into());
        let told = || async {
            tokio::time::sleep(LINGERS).await;
            assert!(!looking.has_left(&ann).await);
            looking.is_lost(&ann, Instant::now()).await
        };
        let ((), lost) = tokio::join!(follow(&looking, &ann), told());
        assert!(lost);

        // It connects again, as each does.
        let connects = async {
            follow(&looking, &ann).await;
            follow(&looking, &ann).await;
        };
        let ((), lost) = tokio::join!(connects, told());
        assert!(!lost);

        // It hides the page once it was told.
        let hides = async {
            let page = looking.open(ann.clone());
            tokio::time::sleep(LINGERS * 2).await;
            drop(page);
        };
        let ((), lost) = tokio::join!(hides, told());
        assert!(!lost);
    }
}
