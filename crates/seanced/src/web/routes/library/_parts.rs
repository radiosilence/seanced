//! The live part of the page: the run going over the library, drawn as each album is done.

use std::sync::Arc;

use askamastar::{Changes, Part, view};
use axum::response::Result;
use koan_kit_web as kit;

use super::_actions::apply::Clear;
use super::{Library, SHOWN};
use crate::live::{self, Topic};
use crate::web::UiState;
use crate::web::state::library::rel;
use crate::web::state::library::runs::{LibraryRun, Outcome};

/// The run panel: the run going or the last one, and those waiting. It is
/// drawn as each album is done, and the list under it only once all are.
#[view("library/run.html")]
pub(in crate::web) struct RunPanel {
    /// The page it is on, whose address says how many albums are listed.
    at: Library,
    run: LibraryRun,
    /// What each of those waiting will do.
    waiting: Vec<String>,
    root: String,
}

impl Part for RunPanel {
    type Key = Library;
    type Cx = UiState;

    fn key(&self) -> Library {
        self.at.clone()
    }

    async fn load(at: Library, s: &UiState) -> Result<Self> {
        let queue = s.runs.queue.lock();
        Ok(Self {
            at,
            run: queue.run.clone(),
            waiting: queue.waiting().collect(),
            root: s.app.library.root_text(),
        })
    }

    fn changes(_: Library, _: &UiState) -> Changes {
        live::follow([Topic::Run])
    }
}

impl RunPanel {
    /// The results, newest first, those that did not wholly work before the rest.
    fn listed(&self) -> impl Iterator<Item = &Outcome> {
        let results = self.run.results.iter().map(Arc::as_ref).rev();
        let (bad, good): (Vec<_>, Vec<_>) = results.partition(|r| r.trouble());
        bad.into_iter().chain(good).take(self.at.ran)
    }
    /// How many albums done are not listed.
    fn left(&self) -> usize {
        self.run.results.len().saturating_sub(self.at.ran)
    }
    fn more(&self) -> Library {
        self.at.ran(self.at.ran.saturating_add(SHOWN))
    }
    /// The page with the album of `done` open in it. The list's search splits
    /// on spaces, so each word of the path is a term.
    fn href(&self, done: &Outcome) -> String {
        let path = done.to.as_deref().unwrap_or(&done.path);
        let q: Vec<String> = rel(&self.root, path)
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| format!("path:{w}"))
            .collect();
        Library::showing(path).q(q.join(" ")).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::Draw as _;
    use crate::web::state::library::action::Action;

    #[test]
    fn a_long_run_lists_what_failed_and_the_last_albums_first() {
        let done = |n: usize| {
            Arc::new(Outcome {
                path: format!("/m/Album {n}"),
                to: None,
                ok: n != 0,
                detail: String::new(),
                problems: Vec::new(),
            })
        };
        let drawn = |at| {
            let run = LibraryRun {
                action: Some(Action::Convert),
                total: 500,
                done: 500,
                results: (0..500).map(done).collect(),
                ..Default::default()
            };
            let panel = RunPanel {
                at,
                run,
                waiting: Vec::new(),
                root: "/m".into(),
            };
            panel.draw()
        };
        let rows = |html: &str| html.matches("<li id=\"run-").count();
        let html = drawn(Library::at());
        assert_eq!(rows(&html), SHOWN);
        for (album, listed) in [(0, true), (499, true), (1, false)] {
            assert_eq!(html.contains(&format!("Album {album}<")), listed, "{album}");
        }
        assert!(html.contains("Show more (300 more)"));
        let html = drawn(Library::at().ran(500));
        assert_eq!(rows(&html), 500);
        assert!(!html.contains("Show more"));
    }
}
