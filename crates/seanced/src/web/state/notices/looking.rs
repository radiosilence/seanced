//! Which browsers have a page in view.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::stream::{Stream, unfold};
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
    /// Counts a page of `browser` for as long as the stream is held, which says nothing.
    pub fn hold(&self, browser: Browser) -> impl Stream<Item = ()> + Send + 'static {
        let mut looking = self.0.lock();
        looking.retain(|_, pages| pages.count());
        let pages = looking.entry(browser.clone()).or_insert(Pages::Open(0));
        *pages = match pages {
            Pages::Open(n) => Pages::Open(*n + 1),
            Pages::ClosedAt(_) => Pages::Open(1),
        };
        drop(looking);
        let held = Held {
            looking: self.clone(),
            browser,
        };
        unfold(held, |held| async {
            std::future::pending::<()>().await;
            Some(((), held))
        })
    }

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

    #[test]
    fn a_browser_looks_while_any_page_of_it_is_followed_and_a_moment_more() {
        let looking = Looking::default();
        let ann = Browser([1].as_slice().into());
        let (first, second) = (looking.hold(ann.clone()), looking.hold(ann.clone()));
        drop(first);
        drop(second);
        assert_eq!(looking.now(), std::slice::from_ref(&ann));
        std::thread::sleep(LINGERS);
        assert_eq!(looking.now(), []);
        let _again = looking.hold(ann.clone());
        assert_eq!(looking.now(), [ann]);
    }
}
