//! The Activity tab: what other users do with our shares, as it happens and
//! over the last week.

use std::sync::Arc;

use askamastar::{Changes, Page, RouterExt as _, get, view};
use axum::Router;
use axum::extract::State;
use axum::response::Result;
use koan_kit_web as kit;

use super::__root::{Frame, Tab};
use super::search::Search;
use crate::App;
use crate::activity::{ShareEvent, Trends as Totals};
use crate::live::{self, Topic};
use crate::web::UiState;

pub(in crate::web) fn router() -> Router<UiState> {
    Router::new().page::<Activity>()
}

#[get("/activity")]
pub(in crate::web) struct Activity;

#[view("activity/page.html")]
pub(in crate::web) struct ActivityView {
    frame: Frame,
    feed: Feed,
    trends: anyhow::Result<Trends>,
}

impl Page for Activity {
    type Cx = State<UiState>;
    type View = ActivityView;

    async fn load(&self, s: &State<UiState>) -> Result<ActivityView> {
        Ok(ActivityView {
            frame: Frame::of(&s.app, Tab::Activity).await?,
            feed: Feed::now(&s.app),
            trends: s.app.activity.week().await.map(Trends),
        })
    }

    fn changes(&self, _: &State<UiState>) -> Changes {
        live::follow([Topic::Activity])
    }
}

/// What other users did, newest first.
struct Feed {
    events: Vec<ShareEvent>,
    /// Searches this hour: all, answered by our shares, relayed by the
    /// distributed network.
    hour: (u64, u64, u64),
}

impl Feed {
    fn now(app: &App) -> Self {
        Self {
            events: app.activity.feed(100),
            hour: app.activity.this_hour(),
        }
    }
    fn when(&self, e: &ShareEvent) -> kit::Time<'static> {
        kit::Time::millis(e.at.timestamp_millis()).clock()
    }
    fn what(&self, e: &ShareEvent) -> &'static str {
        match e.kind.as_str() {
            "browse" => "browsed your shares",
            "folder" => "opened",
            "search" => "searched",
            "upload" => "started downloading",
            "uploaded" => "downloaded",
            _ => "stopped downloading",
        }
    }
    fn leaf<'a>(&self, path: &'a str) -> &'a str {
        crate::web::leaf(path)
    }
}

/// The last week, summed up.
struct Trends(Arc<Totals>);

impl Trends {
    fn share(&self, part: &u64, whole: &u64) -> u64 {
        (part * 100).checked_div(*whole).unwrap_or(0)
    }
    fn search_href(&self, term: &str) -> String {
        Search::at().q(vec![term.to_string()]).to_string()
    }
    fn ago(&self, t: &chrono::DateTime<chrono::Utc>) -> kit::Time<'static> {
        crate::web::ago(*t)
    }
}
