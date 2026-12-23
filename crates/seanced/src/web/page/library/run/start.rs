//! What starts a run, and what takes a finished one off the page.

use std::collections::HashMap;

use askamastar::post;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::sse::Event;
use axum::response::{IntoResponse, Response};
use koan_kit_web as kit;

use super::super::plan::Action;
use super::super::{Part, copies, copies_key, key, selection, slot_in};
use super::{Ended, LibraryRun, queue};
use crate::web::{UiState, accepted, failed, field, fields};

/// Apply an action to the albums ticked in its preview, in the background.
/// The response follows the run and, when it ends, says how it went; the
/// page shows the run and, once it ends, the list as it now is.
#[post("/library/apply/{action}")]
pub(in crate::web) struct Apply {
    action: Action,
}

pub(in crate::web) async fn apply(
    Apply { action }: Apply,
    State(s): State<UiState>,
    body: Bytes,
) -> Response {
    let form = fields(&body);
    let paths: Vec<String> = form
        .iter()
        .filter(|(k, v)| k == "path" && !v.is_empty())
        .map(|(_, v)| v.clone())
        .collect();
    if paths.is_empty() {
        return failed(&anyhow::anyhow!("nothing ticked"));
    }
    let from = slot_in(&form);
    // What the preview attached to each album, by its key.
    let with: HashMap<String, String> = form
        .iter()
        .filter_map(|(k, v)| Some((k.strip_prefix("with-")?.to_string(), v.clone())))
        .collect();
    let split = field(&form, "split").unwrap_or_default().to_string();
    let rx = match queue(&s, action, paths, with, split).await {
        Ok(rx) => rx,
        Err(e) => return failed(&e),
    };
    askama_datastar::stream(async_stream::stream! {
        // What it was applied from goes back to how it reads, every form on
        // it closed.
        for part in Part::ALL {
            if from != "lib" || matches!(part, Part::Preview) {
                yield part.close(&from);
            }
        }
        let Ok(Ended { words, ok }) = rx.await else {
            return;
        };
        let flash = if ok { kit::Flash::ok(&words) } else { kit::Flash::bad(&words) };
        yield flash.patch().into();
    })
    .into_response()
}

/// Keeps one copy of an album and bins the others, as the list showed them:
/// `copies` is all of them and `album` the one kept, by their keys. Refused
/// when they are no longer the copies, so only an album another copy of which
/// is kept goes.
#[post("/library/keep/{show}/{copies}/{album}")]
pub(in crate::web) struct Keep {
    show: String,
    copies: String,
    album: String,
}

pub(in crate::web) async fn keep(State(s): State<UiState>, k: Keep) -> Response {
    let overview = match s.app.library.overview().await {
        Ok(o) => o,
        Err(e) => return confirmed(Err(e)),
    };
    let bin = copies(&overview, &k.show)
        .unwrap_or_default()
        .into_iter()
        .find(|set| {
            copies_key(set.iter().map(String::as_str)) == k.copies
                && set.iter().any(|p| key(p) == k.album)
        })
        .map(|set| set.into_iter().filter(|p| key(p) != k.album).collect())
        .unwrap_or_else(Vec::new);
    if bin.is_empty() {
        return confirmed(Err(anyhow::anyhow!(
            "The copies have changed since the list was drawn. Find them again."
        )));
    }
    let n = bin.len();
    confirmed(
        queue(&s, Action::Bin, bin, HashMap::new(), String::new())
            .await
            .map(|_| format!("Binning {n} album{}.", if n == 1 { "" } else { "s" })),
    )
}

/// Bin the files named of tracks the album holds twice.
#[post("/library/doubles")]
pub(in crate::web) struct BinDoubles {}

pub(in crate::web) async fn doubles(
    _: BinDoubles,
    State(s): State<UiState>,
    body: Bytes,
) -> Response {
    let form = fields(&body);
    let path = field(&form, "path").unwrap_or_default().to_string();
    let files: Vec<&str> = form
        .iter()
        .filter(|(k, _)| k == "file")
        .map(|(_, v)| v.as_str())
        .collect();
    if path.is_empty() || files.is_empty() {
        return confirmed(Err(anyhow::anyhow!("No files chosen.")));
    }
    let n = files.len();
    let with = HashMap::from([(key(&path), serde_json::json!(files).to_string())]);
    confirmed(
        queue(&s, Action::Doubles, vec![path], with, String::new())
            .await
            .map(|_| format!("Binning {n} file{}.", if n == 1 { "" } else { "s" })),
    )
}

/// Takes the results of the run `id` off the page, once it is over. A run
/// started since is left.
#[post("/library/run/{id}/clear")]
pub(in crate::web) struct Clear {
    id: u64,
}

pub(in crate::web) async fn clear(State(s): State<UiState>, Clear { id }: Clear) -> Response {
    let mut run = s.library.run.lock();
    if run.id == id && !run.running {
        *run = LibraryRun {
            id: run.id,
            waiting: std::mem::take(&mut run.waiting),
            tickets: run.tickets,
            ..Default::default()
        };
    }
    accepted()
}

/// Convert the albums ticked, or all the filter admits, to FLAC. The index
/// says which hold anything to convert, and converting checks every file
/// before it changes one, so there is nothing for a preview to work out.
#[post("/library/convert")]
pub(in crate::web) struct Convert {}

pub(in crate::web) async fn convert(_: Convert, State(s): State<UiState>, body: Bytes) -> Response {
    let form = fields(&body);
    let started: anyhow::Result<String> = async {
        let rows = selection(&s, &form).await?;
        anyhow::ensure!(!rows.is_empty(), "Select an album first.");
        let selected = rows.len();
        let paths = s
            .app
            .library
            .unconverted(rows.into_iter().map(|r| r.album.path).collect())
            .await?;
        let n = paths.len();
        anyhow::ensure!(
            n > 0,
            "Nothing selected has a WAV, AIFF or ALAC file to convert."
        );
        queue(&s, Action::Convert, paths, HashMap::new(), String::new()).await?;
        let mut words = format!("Converting {n} album{}", if n == 1 { "" } else { "s" });
        if selected > n {
            words.push_str(&format!("; {} had nothing to convert", selected - n));
        }
        Ok(words + ".")
    }
    .await;
    confirmed(started)
}

/// The answer to a run asked for through the page's confirmation, which is
/// held open until its request ends: an error shows in it, and otherwise it
/// closes at once, leaving the run panel to follow the run.
fn confirmed(started: anyhow::Result<String>) -> Response {
    match started {
        Ok(words) => askama_datastar::events([
            Event::from(kit::Confirm::close()),
            kit::Flash::ok(words).patch().into(),
        ]),
        Err(e) => askama_datastar::events([Event::from(kit::Confirm::error(format!("{e:#}")))]),
    }
}
