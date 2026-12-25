//! New album art, from when it is chosen until it is applied.

use std::collections::HashMap;

use crate::art::Image;

/// Album art previewed and not yet applied, by token: what applying writes
/// is the image the preview showed, not a second fetch of its URL.
pub(in crate::web) type ArtStash = std::sync::Arc<
    parking_lot::Mutex<HashMap<String, (std::time::Instant, std::sync::Arc<Image>)>>,
>;

/// How long a previewed image waits to be applied, and how many wait.
const ART_KEPT: std::time::Duration = std::time::Duration::from_secs(3600);

pub(in crate::web) const ART_HELD: usize = 4;

pub(in crate::web) fn stash(art: &ArtStash, image: Image) -> String {
    let mut held = art.lock();
    held.retain(|_, (at, _)| at.elapsed() < ART_KEPT);
    while held.len() >= ART_HELD {
        let Some(oldest) = held
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        held.remove(&oldest);
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    held.insert(
        token.clone(),
        (std::time::Instant::now(), std::sync::Arc::new(image)),
    );
    token
}

pub(in crate::web) fn stashed(art: &ArtStash, token: &str) -> Option<std::sync::Arc<Image>> {
    art.lock()
        .get(token)
        .filter(|(at, _)| at.elapsed() < ART_KEPT)
        .map(|(_, i)| i.clone())
}
