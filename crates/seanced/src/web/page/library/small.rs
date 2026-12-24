//! The small covers beside albums in a list. Most covers are inside the music and some are 4000 pixels on a side, so each
//! is read and shrunk as a browser first shows it, and kept on disk until the album's folder changes.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use askamastar::get;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use koan_kit_web as kit;
use tokio::sync::Semaphore;

use super::key;
use super::shelf::files;
use crate::library::Library;
use crate::web::UiState;

/// Pixels on a side: three for each that the largest is drawn at.
const SIDE: u32 = 168;

/// How many are made at once.
const AT_ONCE: usize = 3;

/// The megabytes that those being unpacked may take together: what three of 4000 pixels on a side do, or one as large as
/// [`shrunk`](crate::art::shrunk) takes.
const MEMORY: u32 = 450;

/// The megabytes that a cover takes as it is unpacked. A pixel is three bytes, and in a progressive JPEG six more until
/// all of it is read.
fn takes((width, height): (u32, u32)) -> u32 {
    let bytes = (u64::from(width) * u64::from(height)).saturating_mul(9);
    u32::try_from(bytes / 1_000_000).map_or(MEMORY, |mb| mb.clamp(1, MEMORY))
}

/// What an album without a cover answers, a clear GIF, for the artwork's own ground to show through it. A picture that
/// failed would be asked for again, and every file of the album read for it.
const CLEAR: &[u8] =
    b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\0\0\0!\xf9\x04\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";

/// A browser shows the one it has at once, and asks behind it whether that is still the cover.
const CACHED: &str = "private, max-age=0, stale-while-revalidate=31536000";

/// The answer where there is no saying what the cover is: the album has moved, or could not be read. It is not kept, and
/// is asked for again after a few minutes.
fn unknown() -> Response {
    let about = [
        (header::CACHE_CONTROL, "private, max-age=300"),
        (header::CONTENT_TYPE, "image/gif"),
    ];
    (about, CLEAR).into_response()
}

/// The covers made: a file for each album, named by its key, that begins with what its folder was at.
#[derive(Clone)]
pub(in crate::web) struct Small(Arc<Kept>);

struct Kept {
    dir: PathBuf,
    making: Semaphore,
    memory: Semaphore,
}

impl Small {
    pub(in crate::web) fn at(dir: PathBuf) -> Self {
        Self(Arc::new(Kept {
            dir,
            making: Semaphore::new(AT_ONCE),
            memory: Semaphore::new(MEMORY as usize),
        }))
    }

    /// The cover of the album at `path`, made small, or [`CLEAR`] if it has none.
    async fn made(&self, library: &Library, path: &str) -> anyhow::Result<Vec<u8>> {
        // One whose page has been left before its turn is not made: its request was dropped.
        let _turn = self.0.making.acquire().await?;
        let Some((bytes, from)) = library.cover(path).await? else {
            let mut files = library.art(path).await?.files.into_iter();
            return match files.find_map(|f| Some(anyhow::anyhow!("{}: {}", f.file, f.error?))) {
                Some(unread) => Err(unread),
                None => Ok(CLEAR.to_vec()),
            };
        };
        let size = crate::art::dimensions(&bytes).unwrap_or_default();
        let _memory = self.0.memory.acquire_many(takes(size)).await?;
        tokio::task::block_in_place(|| crate::art::shrunk(&bytes, SIDE))
            .map_err(|e| e.context(from.display().to_string()))
    }

    /// The one kept for `album`, if its folder is still at `stamp`.
    async fn kept(&self, album: &str, stamp: u64) -> Option<Vec<u8>> {
        let file = tokio::fs::read(self.0.dir.join(album)).await.ok()?;
        file.strip_prefix(&stamp.to_le_bytes()).map(<[u8]>::to_vec)
    }

    async fn keep(&self, album: &str, stamp: u64, picture: &[u8]) -> std::io::Result<()> {
        let dir = &self.0.dir;
        tokio::fs::create_dir_all(dir).await?;
        let part = dir.join(format!("{album}.{}", uuid::Uuid::new_v4().simple()));
        tokio::fs::write(&part, [&stamp.to_le_bytes()[..], picture].concat()).await?;
        tokio::fs::rename(&part, dir.join(album)).await
    }

    /// Deletes those of albums that are no longer at their path.
    pub(in crate::web) async fn tidy(&self, library: &Library) -> anyhow::Result<()> {
        let albums = library.albums(&[]).await?;
        let held: HashSet<String> = albums.iter().map(|a| key(&a.path)).collect();
        let mut files = match tokio::fs::read_dir(&self.0.dir).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            files => files?,
        };
        while let Some(file) = files.next_entry().await? {
            if !held.contains(&*file.file_name().to_string_lossy()) {
                tokio::fs::remove_file(file.path()).await?;
            }
        }
        Ok(())
    }
}

/// The small cover of the album at `path`, drawn as large as its class says. `changed` is when its art last did, by which
/// an open page asks for another.
pub(in crate::web) fn small(path: &str, changed: i64) -> kit::Artwork<'static> {
    kit::Artwork::new(SmallCover::at(key(path)).v(changed).to_string())
        .lazy(true)
        .watched(false)
}

/// Named by the album's key, which its row has too: thousands of paths written once more would add a fifth to the list.
#[get("/library/cover/{album}")]
pub(in crate::web) struct SmallCover {
    album: String,
    v: i64,
}

pub(in crate::web) async fn small_cover(
    State(s): State<UiState>,
    headers: HeaderMap,
    SmallCover { album, .. }: SmallCover,
) -> Response {
    let library = &s.app.library;
    let Ok(Some(path)) = library.path_of(|path| key(path) == album).await else {
        return unknown();
    };
    let stamp = files(&path).await;
    let tag = format!("\"{stamp:016x}\"");
    let has = headers.get(header::IF_NONE_MATCH);
    let has = has.and_then(|has| has.to_str().ok());
    let about = [
        (header::CACHE_CONTROL, CACHED.to_string()),
        (header::ETAG, tag.clone()),
    ];
    if has.is_some_and(|has| has.contains(&tag)) {
        return (StatusCode::NOT_MODIFIED, about).into_response();
    }
    let picture = match s.small.kept(&album, stamp).await {
        Some(picture) => picture,
        None => match s.small.made(library, &path).await {
            Ok(picture) => {
                if let Err(e) = s.small.keep(&album, stamp, &picture).await {
                    tracing::warn!(error = %e, "could not keep a small cover");
                }
                picture
            }
            Err(e) => {
                tracing::warn!(album = path, error = format!("{e:#}"), "no small cover");
                return unknown();
            }
        },
    };
    let Some(kind) = crate::art::mime_of(&picture) else {
        return unknown();
    };
    (about, [(header::CONTENT_TYPE, kind)], picture).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_cover_is_unpacked_alone() {
        assert_eq!(takes((4000, 4000)), 144, "three of them at once");
        assert_eq!(takes((7100, 7100)), MEMORY);
        assert_eq!(
            takes((u32::MAX, u32::MAX)),
            MEMORY,
            "it is refused, not waited for"
        );
        assert_eq!(takes((0, 0)), 1);
    }
}
