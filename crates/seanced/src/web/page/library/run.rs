//! Library actions applied in the background, one at a time in the order
//! they were asked for, each album saved as it finishes so a restart takes
//! up where it stopped.

use std::collections::HashMap;
use std::sync::Arc;

use askamastar::{Changes, Part, view};
use axum::response::Result;
use koan_kit_web as kit;

use super::plan::Action;
use super::{Library, SHOWN, key, rel};
use crate::library::TagEdits;
use crate::live::{self, Topic, Watched};
use crate::web::UiState;

mod albums;
pub(in crate::web) mod start;

use start::Clear;

/// The library's runs: the one going or the last and those waiting, the slot
/// each takes in turn, and the lock held while one joins the queue.
#[derive(Clone)]
pub(in crate::web) struct Runs {
    pub(in crate::web) queue: Arc<Watched<Queue>>,
    /// Held by the run going; those waiting take it in turn.
    slot: Arc<tokio::sync::Mutex<()>>,
    /// Held while a run takes its ticket and joins the queue.
    queueing: Arc<tokio::sync::Mutex<()>>,
}

impl Runs {
    pub(in crate::web) fn new() -> Self {
        Self {
            queue: Arc::new(Watched::new(Queue::starting())),
            slot: Default::default(),
            queueing: Default::default(),
        }
    }
}

/// Take up the runs a restart interrupted, before the server answers anyone,
/// so nothing asked for since queues ahead of them.
pub(in crate::web) fn resume(s: &UiState) {
    let queueing = s
        .library
        .queueing
        .clone()
        .try_lock_owned()
        .expect("nothing else holds a new lock");
    tokio::spawn(resume_queued(s.clone(), queueing));
}

/// The run going, or the last one, and those that follow.
pub(in crate::web) struct Queue {
    pub(in crate::web) run: LibraryRun,
    /// Runs asked for while this one works, in the order they start.
    waiting: Vec<Queued>,
    tickets: u64,
}

impl Queue {
    /// Before any run, numbered from when the service started, so a page
    /// from before a restart is behind every run after it.
    fn starting() -> Self {
        Self {
            run: LibraryRun {
                id: chrono::Utc::now().timestamp_millis().max(0) as u64,
                ..Default::default()
            },
            waiting: Vec::new(),
            tickets: 0,
        }
    }

    /// Puts one among those waiting, by its ticket.
    fn add(&mut self, next: Queued) -> [Topic; 1] {
        self.tickets = self.tickets.max(next.ticket);
        let at = self.waiting.partition_point(|q| q.ticket < next.ticket);
        self.waiting.insert(at, next);
        [Topic::Run]
    }
}

/// A background run of one action over albums, and how far it has got.
/// Each album takes from a moment (a move) to seconds (a MusicBrainz
/// lookup, decoding for gain), so it runs apart from the request that
/// started it, and the page follows it.
#[derive(Clone, Default)]
pub(in crate::web) struct LibraryRun {
    /// Which index and overview it began with.
    since: (u64, u64),
    /// Counts runs, so a page following one knows when another starts.
    id: u64,
    action: Option<Action>,
    total: usize,
    done: usize,
    current: Option<String>,
    running: bool,
    results: Vec<Arc<Outcome>>,
    error: Option<String>,
}

struct Queued {
    ticket: u64,
    action: Action,
    paths: Vec<String>,
    with: HashMap<String, String>,
    split: String,
    /// The page that asked for it, waiting to hear how it ended; none for
    /// one taken up again after a restart.
    ended: Option<tokio::sync::oneshot::Sender<Ended>>,
}

/// How a run ended: what to tell the person, and whether all of it worked.
struct Ended {
    words: String,
    ok: bool,
}

impl Queued {
    /// Points the run at where the run before it moved its albums.
    fn follow(&mut self, moved: &HashMap<String, String>) {
        for path in &mut self.paths {
            if let Some(to) = moved.get(path) {
                if let Some(mut w) = self.with.remove(&key(path)) {
                    // An edit names the files it changes one by one: they
                    // moved with the album.
                    if self.action == Action::Edit
                        && let Ok(mut edits) = serde_json::from_str::<TagEdits>(&w)
                    {
                        for (file, _) in &mut edits.tracks {
                            if let Ok(rest) = file.strip_prefix(path.as_str()) {
                                *file = std::path::Path::new(to).join(rest);
                            }
                        }
                        w = serde_json::to_string(&edits).unwrap_or(w);
                    }
                    self.with.insert(key(to), w);
                }
                *path = to.clone();
            }
        }
    }
    fn label(&self) -> String {
        let albums = counted(self.paths.len(), "album");
        format!("{} {albums}", self.action.doing())
    }
}

fn counted(n: usize, of: &str) -> String {
    format!("{n} {of}{}", if n == 1 { "" } else { "s" })
}

pub(in crate::web) struct Outcome {
    path: String,
    /// Where the album is now, when the action moved it.
    to: Option<String>,
    ok: bool,
    detail: String,
    problems: Vec<String>,
}

impl LibraryRun {
    fn verb(&self) -> &'static str {
        match self.action {
            Some(a) if self.running => a.doing(),
            Some(a) => a.done(),
            None => "",
        }
    }
    fn failed(&self) -> usize {
        self.results.iter().filter(|r| !r.ok).count()
    }
    /// Albums done, but not all of it.
    fn partial(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.ok && !r.problems.is_empty())
            .count()
    }
    /// Something did not work, so the results are shown without being asked for.
    fn trouble(&self) -> bool {
        self.error.is_some() || self.failed() > 0 || self.partial() > 0
    }
    /// How many of its albums a run that is over did, of those it was given.
    fn tally(&self) -> String {
        let did = self.done - self.failed();
        let albums = if self.total == 1 { "album" } else { "albums" };
        if did == self.total {
            format!("{did} {albums}")
        } else {
            format!("{did} of {} {albums}", self.total)
        }
    }
    fn ended(&self) -> Ended {
        let mut words = format!("{} {}", self.verb(), self.tally());
        if self.failed() > 0 {
            words.push_str(&format!(", {} failed", self.failed()));
        }
        if self.partial() > 0 {
            words.push_str(&format!(", {} with problems", self.partial()));
        }
        if let Some(e) = &self.error {
            words.push_str(&format!("; stopped: {e}"));
        }
        Ended {
            words,
            ok: !self.trouble(),
        }
    }
}

impl Outcome {
    /// The library page showing this album, opened. The list's search splits
    /// on spaces, so each word of the path is a term.
    fn href(&self, root: &str) -> String {
        let path = self.to.as_deref().unwrap_or(&self.path);
        let q: Vec<String> = rel(root, path)
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| format!("path:{w}"))
            .collect();
        Library::showing(path).q(q.join(" ")).to_string()
    }
    fn trouble(&self) -> bool {
        !self.ok || !self.problems.is_empty()
    }
}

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
        let queue = s.library.queue.lock();
        Ok(Self {
            at,
            run: queue.run.clone(),
            waiting: queue.waiting.iter().map(Queued::label).collect(),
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
}

impl LibraryRun {
    pub(in crate::web) fn running(&self) -> bool {
        self.running
    }
}

/// Queue an action, answering with what hears how it ends.
async fn queue(
    s: &UiState,
    action: Action,
    paths: Vec<String>,
    with: HashMap<String, String>,
    split: String,
) -> anyhow::Result<tokio::sync::oneshot::Receiver<Ended>> {
    // Held from the ticket to the queue, so actions queue in ticket order.
    let queueing = s.library.queueing.lock().await;
    let ticket =
        crate::db::queue_library_action(&s.app.db, action.slug(), &paths, &with, &split).await?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let next = Queued {
        ticket,
        action,
        paths,
        with,
        split,
        ended: Some(tx),
    };
    s.library.queue.write(|queue| queue.add(next));
    drop(queueing);
    run_next(s);
    Ok(rx)
}

/// Take the next queued action once the one before it has finished. Each
/// action queued spawns one of these, so each is run once.
fn run_next(s: &UiState) {
    let (app, state, art, slot) = (
        s.app.clone(),
        s.library.queue.clone(),
        s.art.clone(),
        s.library.slot.clone(),
    );
    tokio::spawn(async move {
        use futures_util::FutureExt;
        let _slot = slot.lock().await;
        let mut next = None;
        state.write(|queue| {
            if queue.waiting.is_empty() {
                return None;
            }
            let q = next.insert(queue.waiting.remove(0));
            queue.run = LibraryRun {
                id: queue.run.id + 1,
                action: Some(q.action),
                total: q.paths.len(),
                running: true,
                since: app.library.version(),
                ..Default::default()
            };
            Some(Topic::Run)
        });
        let Some(q) = next else {
            return;
        };
        let quiet = app.library.quiet();
        let Queued {
            ticket,
            action,
            paths,
            with,
            split,
            ended,
        } = q;
        // A panic in the run still frees the slot.
        let ran = std::panic::AssertUnwindSafe(albums::run(
            &app, &state, &art, ticket, action, &paths, &with, &split,
        ))
        .catch_unwind()
        .await;
        let mut result = None;
        let mut waiting = Vec::new();
        state.write(|queue| {
            let run = &mut queue.run;
            run.error = match ran {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(format!("{e:#}")),
                Err(_) => Some("stopped by an internal error".into()),
            };
            run.current = None;
            run.running = false;
            let moved: HashMap<String, String> = run
                .results
                .iter()
                .filter_map(|r| Some((r.path.clone(), r.to.clone()?)))
                .collect();
            for q in &mut queue.waiting {
                q.follow(&moved);
                waiting.push((q.ticket, q.paths.clone(), q.with.clone()));
            }
            result = Some(queue.run.ended());
            [Topic::Run]
        });
        drop(quiet);
        if let Err(e) = crate::db::finish_library_action(&app.db, ticket, waiting).await {
            tracing::warn!(error = %e, "could not save the library queue");
        }
        if let Some((tx, result)) = ended.zip(result) {
            let _ = tx.send(result);
        }
    });
}

/// Take up the library actions a restart interrupted, each from the first
/// album it had not finished, and those queued behind them. `queueing` is
/// held from before the server answers, so nothing asked for since queues
/// ahead of them.
async fn resume_queued(s: UiState, queueing: tokio::sync::OwnedMutexGuard<()>) {
    let queued = match crate::db::library_queue(&s.app.db).await {
        Ok(q) => q,
        Err(e) => {
            tracing::warn!(error = %e, "could not read the library queue");
            return;
        }
    };
    let mut moved: HashMap<String, String> = HashMap::new();
    for q in queued {
        let end = |t| crate::db::finish_library_action(&s.app.db, t, Vec::new());
        let Some(action) = Action::parse(&q.action) else {
            let _ = end(q.ticket).await;
            continue;
        };
        let mut next = Queued {
            ticket: q.ticket,
            action,
            paths: q
                .paths
                .into_iter()
                .filter(|p| !q.done.contains_key(p))
                .collect(),
            with: q.attached,
            split: q.split,
            ended: None,
        };
        next.follow(&moved);
        moved.extend(
            q.done
                .into_iter()
                .filter_map(|(from, to)| Some((from, to?))),
        );
        if next.paths.is_empty() {
            let _ = end(q.ticket).await;
            continue;
        }
        if action == Action::SetArt {
            // The image chosen was held in memory only.
            let _ = end(q.ticket).await;
            s.library.queue.write(|queue| {
                let run = &mut queue.run;
                run.id += 1;
                run.action = Some(action);
                run.total = next.paths.len();
                run.error = Some(
                    "A restart stopped this before it finished; choose the image again.".into(),
                );
                [Topic::Run]
            });
            continue;
        }
        tracing::info!(
            action = action.slug(),
            albums = next.paths.len(),
            "resuming a library action"
        );
        s.library.queue.write(|queue| queue.add(next));
        run_next(&s);
    }
    drop(queueing);
}

impl LibraryRun {
    /// What the page shows of `library` is as of: the index and overview as they
    /// are, or as the run going found them, and the last run that ended, whose
    /// changes may be to files the index does not hold.
    pub(in crate::web) fn shown_of(&self, library: &crate::library::Library) -> (u64, u64, u64) {
        if self.running {
            (self.since.0, self.since.1, self.id.saturating_sub(1))
        } else {
            let (index, overview) = library.version();
            (index, overview, self.id)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::Draw as _;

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
