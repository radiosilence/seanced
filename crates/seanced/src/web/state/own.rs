//! This account's own shares, as Browse lists them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::peers::Listing;

/// This client's own listing, read from its share index. It is browsed
/// but never downloaded from, so it neither takes a peer's slot nor answers
/// a download.
#[derive(Clone, Default)]
pub(in crate::web) struct Own(Arc<parking_lot::Mutex<Option<(Instant, Listing)>>>);

/// Imports change the library often, so its own listing is read again
/// sooner than a peer's; between reads each step through it is a lookup,
/// not a copy of the share index.
const OWN_FRESH: Duration = Duration::from_secs(60);

impl Own {
    pub(in crate::web) fn listing(&self, engine: &slsk_engine::Engine, fresh: bool) -> Listing {
        let mut c = self.0.lock();
        match &*c {
            Some((at, l)) if !fresh && at.elapsed() < OWN_FRESH => l.clone(),
            _ => {
                let l: Listing = Arc::new(engine.own_shares());
                *c = Some((Instant::now(), l.clone()));
                l
            }
        }
    }
}
