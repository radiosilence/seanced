//! The Uploads tab: who is taking what from us now, then what has been sent.

use askamastar::{
    Address as _, Back, Changes, Live, Page, Part as _, RouterExt as _, get, post, view,
};
use axum::Router;
use axum::extract::State;
use axum::response::{Redirect, Result};
use koan_kit_web as kit;
use slsk_engine::slsk_proto::RawStr;

use super::__root::{Frame, Tab};
use crate::App;
use crate::live::{self, Topic};
use crate::web::{MOST, PAGE, UiState};

mod _parts;

use _parts::Sending;

pub(in crate::web) fn router() -> Router<UiState> {
    Router::new().page::<Uploads>().handle(cancel)
}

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
