//! The Uploads tab: who is taking what from us now, then what has been sent.

use askamastar::{Address as _, Back, Changes, Live, Page, Part, get, post, view};
use axum::extract::State;
use axum::response::{Redirect, Result};
use koan_kit_web as kit;
use slsk_engine::slsk_proto::RawStr;

use super::Tab;
use crate::App;
use crate::jobs::views::Transfer;
use crate::live::{self, Topic};
use crate::web::layout::Frame;
use crate::web::{MOST, PAGE, UiState};

#[get("/uploads")]
pub(in crate::web) struct Uploads {
    /// The words narrowing the history.
    filter: String,
    /// How much of the history is shown.
    #[default(PAGE)]
    shown: i64,
}

/// Stops one upload.
#[post("/uploads/cancel")]
pub(in crate::web) struct Cancel {
    username: String,
    filename: String,
}

#[view("uploads/page.html")]
pub(in crate::web) struct UploadsView {
    frame: Frame,
    at: Uploads,
    sending: Live<Sending>,
    history: History,
}

impl Page for Uploads {
    type Cx = State<UiState>;
    type View = UploadsView;

    async fn load(&self, s: &State<UiState>) -> Result<UploadsView> {
        Ok(UploadsView {
            frame: Frame::of(&s.app, Tab::Uploads).await?,
            at: self.clone(),
            sending: Sending::live((), s).await?,
            history: History::newest(&s.app, self.shown, &self.filter).await,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Changes {
        live::follow([Topic::Sent])
    }
}

/// Who is taking what from us, grouped by person: the fastest first. It is
/// read from the engine's memory each time one of the files has moved on.
#[view("uploads/sending.html")]
struct Sending {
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

/// What has been sent, and the day's and week's totals.
struct History {
    history: Vec<crate::db::UploadRow>,
    /// Older history exists beyond that shown.
    more: bool,
    /// Completed uploads today and this week: (files, bytes).
    today: (i64, i64),
    week: (i64, i64),
}

impl History {
    /// The newest `shown` uploads finished whose peer or file holds every
    /// word of `filter`.
    async fn newest(app: &App, shown: i64, filter: &str) -> Self {
        let filter = filter.trim();
        let now = chrono::Utc::now();
        let midnight = now
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .map(|t| t.and_utc())
            .unwrap_or(now);
        let shown = shown.clamp(1, MOST);
        let mut history = crate::db::recent_uploads(&app.db, shown + 1, filter)
            .await
            .inspect_err(|e| tracing::warn!(error = %e, "could not read upload history"))
            .unwrap_or_default();
        let more = shown < MOST && history.len() as i64 > shown;
        history.truncate(shown as usize);
        let (week, today) =
            crate::db::upload_totals(&app.db, now - chrono::Duration::days(7), midnight)
                .await
                .unwrap_or_default();
        Self {
            history,
            more,
            today,
            week,
        }
    }

    fn bytes(&self, b: &i64) -> String {
        kit::size((*b).max(0) as u64)
    }
    fn files(&self, n: &i64) -> String {
        if *n == 1 {
            "1 file".into()
        } else {
            format!("{n} files")
        }
    }
    /// Average speed over the time it was seen sending, when that is known.
    fn rate(&self, h: &crate::db::UploadRow) -> String {
        match h.seconds.filter(|s| *s >= 1.0) {
            Some(s) => kit::rate((h.bytes.max(0) as f64 / s) as u64),
            None => String::new(),
        }
    }
    fn ago(&self, h: &crate::db::UploadRow) -> kit::Time<'static> {
        crate::web::ago(h.finished_at)
    }
    fn leaf<'a>(&self, name: &'a str) -> &'a str {
        crate::web::leaf(name)
    }
}

pub(in crate::web) async fn cancel(
    State(s): State<UiState>,
    back: Back,
    Cancel { username, filename }: Cancel,
) -> Redirect {
    if let Some(e) = s.app.session.engine() {
        e.cancel_upload(&username, &RawStr::from(filename));
    }
    back.or(&Uploads::at())
}
