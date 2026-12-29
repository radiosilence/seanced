//! What starts a run, and what takes a finished one off the page.

use std::collections::HashMap;

use askamastar::{Back, Said, post, said};
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use koan_kit_web as kit;

use super::super::_reads::Drawer;
use super::super::{copies_key, slot_or_lib};
use crate::live::Topic;
use crate::web::state::library::action::Action;
use crate::web::state::library::key;
use crate::web::state::library::runs::{Ended, LibraryRun, counted, queue};
use crate::web::state::library::shelf::{copies, selection};
use crate::web::{Refused, UiState, fields};

/// Apply an action to the albums ticked in its preview, in the background.
/// The response follows the run and, when it ends, says how it went; the
/// page shows the run and, once it ends, the list as it now is.
#[post("/library/apply/{action}")]
pub struct Apply {
    action: Action,
    /// The albums ticked.
    path: Vec<String>,
    /// The key of each album that the preview attached something to, and then
    /// what that was.
    album: Vec<String>,
    with: Vec<String>,
    slot: String,
    #[default(String::new())]
    split: String,
}

pub async fn apply(State(s): State<UiState>, a: Apply) -> Result<Response, Refused> {
    if a.path.is_empty() {
        return Err(Refused::because("nothing ticked"));
    }
    let mut with: HashMap<_, _> = a.album.into_iter().zip(a.with).collect();
    if a.action == Action::Bin {
        // Ticked with no other copy to stay, which the run is told by a blank.
        for path in &a.path {
            with.entry(key(path)).or_default();
        }
    }
    let rx = queue(&s, a.action, a.path, with, a.split).await?;
    let from = slot_or_lib(&a.slot).to_string();
    Ok(askama_datastar::stream(async_stream::stream! {
        // What it was applied from goes back to how it reads, every form on
        // it closed.
        for part in Drawer::ALL {
            if from != "lib" || matches!(part, Drawer::Preview) {
                yield part.close(&from);
            }
        }
        let Ok(Ended { words, ok }) = rx.await else {
            return;
        };
        let flash = if ok { kit::Flash::ok(&words) } else { kit::Flash::bad(&words) };
        yield flash.patch().into();
    })
    .into_response())
}

/// Keeps one copy of an album and bins the others, as the list showed them:
/// `copies` is all of them and `album` the one kept, by their keys. Refused
/// when they are no longer the copies. The run is told which one is kept, and
/// bins the others only while it is there.
#[post("/library/keep/{show}/{copies}/{album}")]
pub struct Keep {
    show: String,
    copies: String,
    album: String,
}

pub async fn keep(State(s): State<UiState>, back: Back, k: Keep) -> Result<(Said, Back), Refused> {
    let overview = s.app.library.overview().await?;
    let mut bin = copies(&overview, &k.show)
        .unwrap_or_default()
        .into_iter()
        .find(|set| copies_key(set.iter().map(String::as_str)) == k.copies)
        .unwrap_or_default();
    let Some(kept) = bin.iter().position(|p| key(p) == k.album) else {
        return Err(Refused::because(
            "The copies have changed since the list was drawn. Find them again.",
        ));
    };
    let kept = bin.remove(kept);
    let n = bin.len();
    let with = bin.iter().map(|p| (key(p), kept.clone())).collect();
    queue(&s, Action::Keep, bin, with, String::new()).await?;
    let words = format!("Binning {}.", counted(n, "album"));
    Ok((said(words), back))
}

/// Bin the files named of tracks the album holds twice.
#[post("/library/doubles")]
pub struct BinDoubles {
    path: String,
    file: Vec<String>,
}

pub async fn doubles(
    State(s): State<UiState>,
    back: Back,
    BinDoubles { path, file }: BinDoubles,
) -> Result<(Said, Back), Refused> {
    if path.is_empty() || file.is_empty() {
        return Err(Refused::because("No files chosen."));
    }
    let n = file.len();
    let with = HashMap::from([(key(&path), serde_json::json!(file).to_string())]);
    queue(&s, Action::Doubles, vec![path], with, String::new()).await?;
    let words = format!("Binning {}.", counted(n, "file"));
    Ok((said(words), back))
}

/// Takes the results of the run `id` off the page, once it is over. A run
/// started since is left.
#[post("/library/run/{id}/clear")]
pub struct Clear {
    id: u64,
}

pub async fn clear(State(s): State<UiState>, back: Back, Clear { id }: Clear) -> Back {
    s.runs.queue.write(|queue| {
        if queue.run.id != id || queue.run.running {
            return None;
        }
        queue.run = LibraryRun {
            id,
            ..Default::default()
        };
        Some(Topic::Run)
    });
    back
}

/// Convert the albums ticked, or all the filter admits, to FLAC. The index
/// says which hold anything to convert, and converting checks every file
/// before it changes one, so there is nothing for a preview to work out.
#[post("/library/convert")]
pub struct Convert {}

pub async fn convert(
    _: Convert,
    State(s): State<UiState>,
    back: Back,
    body: Bytes,
) -> Result<(Said, Back), Refused> {
    let rows = selection(&s, &fields(&body)).await?;
    let selected = rows.len();
    let paths = rows.into_iter().map(|r| r.album.path).collect();
    let paths = s.app.library.unconverted(paths).await?;
    let n = paths.len();
    if n == 0 {
        return Err(Refused::because(
            "Nothing selected has a WAV, AIFF or ALAC file to convert.",
        ));
    }
    queue(&s, Action::Convert, paths, HashMap::new(), String::new()).await?;
    let mut words = format!("Converting {}", counted(n, "album"));
    if selected > n {
        words.push_str(&format!("; {} had nothing to convert", selected - n));
    }
    Ok((said(words + "."), back))
}
