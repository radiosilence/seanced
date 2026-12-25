//! What is being sent now, which changes with each file that moves.

use askamastar::{Changes, Part, view};
use axum::response::Result;
use koan_kit_web as kit;

use super::Cancel;
use crate::App;
use crate::jobs::views::Transfer;
use crate::live::{self, Topic};
use crate::web::UiState;

/// Who is taking what from us, grouped by person: the fastest first. It is
/// read from the engine's memory each time one of the files has moved on.
#[view("uploads/sending.html")]
pub(in crate::web) struct Sending {
    peers: Vec<Peer>,
    sending: usize,
    queued: usize,
    sent: usize,
    shared: usize,
}

/// One person taking files from us.
struct Peer {
    username: String,
    files: Vec<Transfer>,
    done: usize,
    speed: u64,
}

impl Part for Sending {
    type Key = ();
    type Cx = UiState;

    fn key(&self) {}

    async fn load((): (), s: &UiState) -> Result<Self> {
        Ok(Self::now(&s.app))
    }

    fn changes((): (), _: &UiState) -> Changes {
        live::follow([Topic::Account, Topic::Shares, Topic::Sending])
    }
}

impl Sending {
    /// A person's card, which is sent alone while only their files move.
    fn card(&self, p: &Peer) -> kit::Card<'static> {
        let id = crate::web::fingerprint(p.username.as_bytes());
        kit::Card::new(p.username.clone())
            .id(format!("to-{id}"))
            .href(crate::web::profile_href(&p.username))
            .trailing(self.speed(p))
            .about(self.about(p))
    }

    /// How fast the peer is taking files, empty while nothing moves.
    fn speed(&self, p: &Peer) -> String {
        if p.speed > 0 {
            kit::rate(p.speed)
        } else {
            String::new()
        }
    }

    fn about(&self, p: &Peer) -> String {
        let waiting = format!("{} in progress or queued", p.files.len());
        if p.done > 0 {
            format!("{waiting} · {} sent", p.done)
        } else {
            waiting
        }
    }

    fn now(app: &App) -> Self {
        let mut view = Self {
            peers: Vec::new(),
            sending: 0,
            queued: 0,
            sent: 0,
            shared: 0,
        };
        let Some(e) = app.session.engine() else {
            return view;
        };
        view.shared = e.share_counts().1;
        let mut by_user: std::collections::BTreeMap<String, Peer> = Default::default();
        for t in e.uploads() {
            let peer = by_user.entry(t.username.clone()).or_insert_with(|| Peer {
                username: t.username.clone(),
                files: Vec::new(),
                done: 0,
                speed: 0,
            });
            match t.state {
                "completed" => {
                    peer.done += 1;
                    view.sent += 1;
                }
                "cancelled" | "failed" => {}
                state => {
                    if state == "transferring" {
                        view.sending += 1;
                    } else {
                        view.queued += 1;
                    }
                    peer.speed += t.speed;
                    peer.files.push(Transfer::from(t));
                }
            }
        }
        view.peers = by_user
            .into_values()
            .filter(|p| !p.files.is_empty())
            .collect();
        view.peers.sort_by_key(|p| std::cmp::Reverse(p.speed));
        view
    }

    fn leaf<'a>(&self, name: &'a str) -> &'a str {
        crate::web::leaf(name)
    }
    /// What has gone, moved on from this reading until the next.
    fn transfer(&self, t: &Transfer) -> kit::Transfer<'static> {
        kit::Transfer::new(t.bytes, t.size)
            .rate(t.speed, t.measured_at.timestamp_millis())
            .still("waiting")
            .label("upload")
    }
    fn label(&self, t: &Transfer) -> String {
        match (t.state.as_str(), t.place) {
            ("queued", Some(p)) => format!("queued #{p}"),
            ("queued", None) => "queued".into(),
            ("transferring", _) => "sending".into(),
            (s, _) => s.into(),
        }
    }
}
