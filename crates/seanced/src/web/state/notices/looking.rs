//! Which browsers have a page in view.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::stream::{Stream, once};
use parking_lot::Mutex;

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

enum Pages {
    Open(usize),
    ClosedAt(Instant),
}

impl Pages {
    fn count(&self) -> bool {
        match self {
            Self::Open(_) => true,
            Self::ClosedAt(at) => at.elapsed() < LINGERS,
        }
    }
}

impl Looking {
    /// Counts a page of `browser` for as long as the stream is held, which says nothing. It counts from when it is first
    /// read, as a page that is loaded may never be followed.
    pub fn hold(&self, browser: Browser) -> impl Stream<Item = ()> + Send + 'static {
        let looking = self.clone();
        once(async move {
            let _held = looking.open(browser);
            std::future::pending().await
        })
    }

    fn open(&self, browser: Browser) -> Held {
        let mut looking = self.0.lock();
        looking.retain(|_, pages| pages.count());
        let pages = looking.entry(browser.clone()).or_insert(Pages::Open(0));
        *pages = match pages {
            Pages::Open(n) => Pages::Open(*n + 1),
            Pages::ClosedAt(_) => Pages::Open(1),
        };
        drop(looking);
        Held {
            looking: self.clone(),
            browser,
        }
    }

    /// Whether `browser` has no page in view. For one that has just let go of its last, this waits to see if another
    /// follows.
    pub async fn has_left(&self, browser: &Browser) -> bool {
        loop {
            let left = match self.0.lock().get(browser) {
                Some(Pages::Open(_)) => return false,
                Some(Pages::ClosedAt(at)) if at.elapsed() < LINGERS => *at,
                _ => return true,
            };
            tokio::time::sleep_until((left + LINGERS).into()).await;
        }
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
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(pages) = self.looking.0.lock().get_mut(&self.browser) {
            *pages = match pages {
                Pages::Open(n) if *n > 1 => Pages::Open(*n - 1),
                _ => Pages::ClosedAt(Instant::now()),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_browser_looks_while_any_page_of_it_is_followed_and_a_moment_more() {
        let looking = Looking::default();
        let ann = Browser([1].as_slice().into());
        // Loaded, and not followed.
        let _loaded = looking.hold(ann.clone());
        assert_eq!(looking.now(), []);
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
}
