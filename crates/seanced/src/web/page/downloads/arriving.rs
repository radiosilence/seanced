//! What a card says that changes by the second: how a download arrives, and what an import is doing. Each is a part drawn
//! from memory, so the card around it stays as it is and the database is not asked.

use std::sync::Arc;
use std::time::Duration;

use askamastar::{Changes, Part, every, view};
use axum::response::Result;
use koan_kit_web as kit;
use uuid::Uuid;

use crate::App;
use crate::jobs::Stage;
use crate::jobs::progress::{Fetch, Origin, Progress};
use crate::jobs::views::JobFile;
use crate::live::{self, Topic};
use crate::web::percent;

/// Which of the places on a card this is.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Shows {
    /// Why nothing moves, beside where the files come from.
    Wait,
    /// All that has arrived.
    Total,
    /// Each file.
    Files,
}

#[view("downloads/arriving.html")]
pub(super) struct Arriving {
    fetch: Fetch,
    shows: Shows,
    all: Progress,
    files: Vec<JobFile>,
}

impl Part for Arriving {
    type Key = (Fetch, Shows);
    type Cx = Arc<App>;

    fn key(&self) -> Self::Key {
        (self.fetch.clone(), self.shows)
    }

    async fn load((fetch, shows): Self::Key, app: &Arc<App>) -> Result<Self> {
        Ok(Self {
            all: fetch.progress(app),
            files: match shows {
                Shows::Files => fetch.each(app),
                Shows::Wait | Shows::Total => Vec::new(),
            },
            fetch,
            shows,
        })
    }

    fn changes((fetch, _): Self::Key, _: &Arc<App>) -> Changes {
        fetch.changes()
    }
}

impl Arriving {
    /// What the transfer does not say: why a download is not moving
    /// (nothing has arrived yet, or the rest waits in the peer's queue), or
    /// how much a fetch whose size is unknown has received.
    fn wait(&self) -> Option<String> {
        let all = &self.all;
        let peer = match &self.fetch.from {
            Origin::Host(host) if all.bytes == 0 => return Some(format!("waiting for {host}")),
            Origin::Host(_) if all.total == 0 => {
                return Some(format!("{} so far", kit::size(all.bytes)));
            }
            Origin::Host(_) => return None,
            Origin::Peer(_) if all.rate > 0 => return None,
            Origin::Peer(peer) => peer,
        };
        match all.place {
            Some(p) if all.bytes == 0 => Some(format!("place {p} in {peer}'s queue")),
            Some(p) => Some(format!("rest at place {p} in {peer}'s queue")),
            None if all.bytes == 0 => Some("waiting for the peer".into()),
            None => None,
        }
    }

    /// The download as it arrives, moved on from the engine's reading until
    /// the next. Before any of it has arrived, `wait` says what for.
    fn transfer(&self) -> kit::Transfer<'static> {
        let all = &self.all;
        let still = match all {
            Progress { bytes: 0, .. } => "",
            Progress { next: true, .. } => "next file",
            _ => "waiting",
        };
        kit::Transfer::new(all.bytes, all.total)
            .rate(all.rate, all.measured_at.timestamp_millis())
            .still(still)
            .label("download")
            .id(format!("got-{}", self.fetch.job))
            .class("mt-2")
    }

    /// One file of it.
    fn file_transfer(&self, f: &JobFile, n: &usize) -> kit::Transfer<'static> {
        kit::Transfer::new(f.bytes, f.size)
            .id(format!("got-{}-{n}", self.fetch.job))
            .rate(f.bytes_per_sec, f.measured_at.timestamp_millis())
            .label(format!("{} downloading", f.name))
            .class("basis-full")
    }

    fn file_progress(&self, f: &JobFile) -> String {
        if let Some(e) = &f.error {
            return format!("{} · {e}", f.state);
        }
        match f.state.as_str() {
            "completed" => kit::size(f.size),
            _ if f.bytes == 0 => f.state.clone(),
            _ => format!(
                "{} of {} ({}%)",
                kit::size(f.bytes),
                kit::size(f.size),
                percent(f.bytes, f.size)
            ),
        }
    }
}

/// What the import of a job is doing.
#[view("downloads/importing.html")]
pub(super) struct Importing {
    job: Uuid,
    /// None while it waits its turn.
    stage: Option<Stage>,
}

impl Part for Importing {
    type Key = Uuid;
    type Cx = Arc<App>;

    fn key(&self) -> Uuid {
        self.job
    }

    async fn load(job: Uuid, app: &Arc<App>) -> Result<Self> {
        Ok(Self {
            job,
            stage: app.jobs.stage(job),
        })
    }

    fn changes(job: Uuid, _: &Arc<App>) -> Changes {
        // Nothing tells of a request made to MusicBrainz.
        live::follow([Topic::Job(job)]).or(every(Duration::from_secs(1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_that_stands_still_says_what_for() {
        let line = |bytes, rate, next| {
            let fetch = Fetch {
                job: Uuid::nil(),
                from: Origin::Peer("peer".into()),
                files: Arc::default(),
            };
            let all = Progress {
                bytes,
                total: 2,
                rate,
                next,
                ..Progress::default()
            };
            let (shows, files) = (Shows::Total, Vec::new());
            let arriving = Arriving {
                fetch,
                shows,
                all,
                files,
            };
            let html = arriving.transfer().to_string();
            let (_, rate) = html.split_once("<span data-kit-rate>").unwrap();
            rate.split('<').next().unwrap().to_string()
        };
        assert_eq!(line(1, 0, true), "next file");
        assert_eq!(line(1, 0, false), "waiting");
        assert_eq!(line(1, 1, true), "1 B/s");
        assert_eq!(line(0, 0, false), "", "`wait` says it");
        assert_eq!(line(2, 0, false), "", "all of it is here");
    }
}
