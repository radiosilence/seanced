//! The Activity tab: what other users do with our shares, as it happens and
//! over the last week.

use std::sync::Arc;

use askamastar::{Changes, Page, get, view};
use axum::extract::State;
use axum::response::Result;
use koan_kit_web as kit;

use super::Tab;
use crate::App;
use crate::activity::{ShareEvent, Trends as Totals};
use crate::live::Topic;
use crate::web::UiState;
use crate::web::layout::{Frame, changes};

#[get("/activity")]
pub(in crate::web) struct Activity;

#[view("activity/page.html")]
pub(in crate::web) struct ActivityView {
    frame: Frame,
    feed: Feed,
    trends: Trends,
}

impl Page for Activity {
    type Cx = State<UiState>;
    type View = ActivityView;

    async fn load(&self, s: &State<UiState>) -> Result<ActivityView> {
        Ok(ActivityView {
            frame: Frame::of(&s.app, Tab::Activity).await,
            feed: Feed::now(&s.app),
            trends: Trends::of(&s.app).await,
        })
    }

    fn changes(&self, s: &State<UiState>) -> Option<Changes> {
        Some(changes(s, &[Topic::Activity]))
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
struct Trends {
    trends: Option<Arc<Totals>>,
    error: Option<String>,
}

impl Trends {
    async fn of(app: &App) -> Self {
        match app.activity.week().await {
            Ok(t) => Self {
                trends: Some(t),
                error: None,
            },
            Err(e) => Self {
                trends: None,
                error: Some(format!("{e:#}")),
            },
        }
    }
    fn share(&self, part: &u64, whole: &u64) -> u64 {
        (part * 100).checked_div(*whole).unwrap_or(0)
    }
    fn search_href(&self, term: &str) -> String {
        super::search::Search::at()
            .q(vec![term.to_string()])
            .to_string()
    }
    fn ago(&self, t: &chrono::DateTime<chrono::Utc>) -> kit::Time<'static> {
        crate::web::ago(*t)
    }
}
