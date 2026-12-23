//! How far what a job fetches has got. It is read from memory: from the engine, which moves the files, or from the fetch
//! of a link.

use std::sync::Arc;

use askamastar::Changes;
use chrono::{DateTime, Utc};
use slsk_engine::{TransferView, slsk_proto::RawStr};
use uuid::Uuid;

use super::views::{JobFile, instant};
use crate::live::{self, Topic};
use crate::{App, db};

/// What a job fetches and from where, which is what it takes to ask how far it has got.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Fetch {
    pub job: Uuid,
    pub from: Origin,
    pub files: Arc<[db::JobFile]>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum Origin {
    Peer(String),
    /// The host of a link.
    Host(String),
}

/// How far all of it has got.
#[derive(Default)]
pub(crate) struct Progress {
    pub bytes: u64,
    /// Nothing for a link whose size the server did not say.
    pub total: u64,
    /// Bytes a second.
    pub rate: u64,
    pub measured_at: DateTime<Utc>,
    /// The first of its places in the peer's queue, while none of it is arriving.
    pub place: Option<u32>,
    /// The peer has the next file in hand, so what stands still is only between two files.
    pub next: bool,
    /// Some of it has arrived that is worth importing.
    pub landed: bool,
}

impl Fetch {
    pub fn progress(&self, app: &App) -> Progress {
        // A link has no files to count until it is unpacked.
        if let Some((reading, total)) = app.jobs.fetched(self.job) {
            return Progress {
                bytes: reading.bytes,
                total,
                rate: reading.speed,
                measured_at: instant(reading.at),
                ..Progress::default()
            };
        }
        let mut all = Progress::default();
        let mut arriving = false;
        let music = self.files.iter().any(|f| !app.jobs.optional(f));
        for f in &*self.files {
            let (bytes, moving) = read(app, f);
            let state = moving.as_ref().map_or(f.state.as_str(), |t| t.state);
            all.landed |= state == "completed" && !(music && app.jobs.optional(f));
            if f.state == "skipped" {
                continue;
            }
            all.total += f.size as u64;
            all.bytes += bytes;
            if let Some(t) = moving {
                all.rate += t.speed;
                all.measured_at = all.measured_at.max(instant(t.reading.at));
                all.place = all.place.into_iter().chain(place(&t)).min();
                arriving |= t.state == "transferring";
                all.next |= match t.state {
                    "remote" | "starting" => t.error.is_none(),
                    "transferring" => bytes == 0,
                    _ => false,
                };
            }
        }
        all.place = all.place.filter(|_| !arriving);
        all.next &= all.place.is_none();
        all
    }

    pub fn each(&self, app: &App) -> Vec<JobFile> {
        let file = |f: &db::JobFile| {
            let (bytes, moving) = read(app, f);
            let name = String::from_utf8_lossy(&f.remote);
            JobFile {
                path: super::file_path(f),
                name: name.rsplit('\\').next().unwrap_or(&name).to_string(),
                size: f.size as u64,
                bytes,
                bytes_per_sec: moving.as_ref().map_or(0, |t| t.speed),
                measured_at: instant(moving.as_ref().map_or(0, |t| t.reading.at)),
                place: moving.as_ref().and_then(place),
                state: moving
                    .as_ref()
                    .map_or(f.state.clone(), |t| t.state.to_string()),
                error: moving.and_then(|t| t.error).or(f.error.clone()),
            }
        };
        self.files.iter().map(file).collect()
    }

    /// When any of that may have changed.
    pub fn changes(&self) -> Changes {
        live::follow([match &self.from {
            Origin::Peer(peer) => Topic::DownloadsFrom(peer.clone()),
            Origin::Host(_) => Topic::Fetched(self.job),
        }])
    }
}

/// How much of a file has arrived, and its transfer if the engine has one.
fn read(app: &App, f: &db::JobFile) -> (u64, Option<TransferView>) {
    let remote = RawStr(f.remote.clone().into());
    let engine = app.session.engine();
    let moving = engine.and_then(|e| e.download_view(&f.peer, &remote));
    let bytes = match &moving {
        Some(t) => t.reading.bytes,
        None if f.state == "completed" => f.size as u64,
        None => 0,
    };
    (bytes, moving)
}

fn place(t: &TransferView) -> Option<u32> {
    t.place.filter(|place| *place > 0)
}
