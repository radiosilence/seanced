//! The Wishlist tab: searches repeated on the server's interval until
//! something turns up, and the album each became.

use askamastar::{Address as _, Changes, Page, get, post, view};
use axum::extract::State;
use axum::response::{Redirect, Response, Result};
use koan_kit_web as kit;
use uuid::Uuid;

use super::Tab;
use crate::App;
use crate::live::{self, Topic};
use crate::social::Wish;
use crate::web::layout::Frame;
use crate::web::{UiState, failed};

#[get("/wishlist")]
pub(in crate::web) struct Wishlist;

#[post("/wishlist/add")]
pub(in crate::web) struct Add {
    q: String,
    // A box left unticked is not sent.
    #[default(false)]
    lossless: bool,
    #[default(false)]
    grab: bool,
}

#[post("/wishlist/{id}/remove")]
pub(in crate::web) struct Remove {
    id: Uuid,
}

#[view("wishlist/page.html")]
pub(in crate::web) struct WishlistView {
    frame: Frame,
    wishes: Wishes,
}

impl Page for Wishlist {
    type Cx = State<UiState>;
    type View = WishlistView;

    async fn load(&self, s: &State<UiState>) -> Result<WishlistView> {
        Ok(WishlistView {
            frame: Frame::of(&s.app, Tab::Wishlist).await?,
            wishes: Wishes::of(&s.app).await,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([Topic::Account, Topic::Wishes, Topic::Jobs]))
    }
}

struct Row {
    wish: Wish,
    /// The album it became: title and status, while the job exists.
    job: Option<(String, String)>,
}

struct Wishes {
    rows: Vec<Row>,
    error: Option<String>,
    /// The wish searched next, by its id, and when (ms since the epoch).
    next: Option<(Uuid, i64)>,
}

impl Wishes {
    async fn of(app: &App) -> Self {
        let wishes = match app.social.wishes().await {
            Ok(w) => w,
            Err(e) => {
                return Self {
                    rows: Vec::new(),
                    error: Some(format!("{e:#}")),
                    next: None,
                };
            }
        };
        let mut rows = Vec::with_capacity(wishes.len());
        for wish in wishes {
            let job = match wish.job_id {
                Some(id) => crate::db::job(&app.db, id)
                    .await
                    .ok()
                    .flatten()
                    .map(|j| (j.title, j.status)),
                None => None,
            };
            rows.push(Row { wish, job });
        }
        // The wish the loop picks: unfilled, least recently searched.
        let next = rows
            .iter()
            .filter(|r| r.wish.job_id.is_none())
            .min_by_key(|r| r.wish.searched_at)
            .zip(app.social.next_wish())
            .map(|(r, at)| (r.wish.id, at.timestamp_millis()));
        Self {
            rows,
            error: None,
            next,
        }
    }
    fn searched(&self, w: &Wish) -> Option<kit::Time<'static>> {
        w.searched_at.map(crate::web::ago)
    }
    /// When `w` is searched next, if it is the next one.
    fn next_for(&self, w: &Wish) -> Option<i64> {
        let (id, at) = self.next?;
        (id == w.id).then_some(at)
    }
    fn label(&self, status: &str) -> &'static str {
        crate::web::status_label(status)
    }
}

pub(in crate::web) async fn add(
    State(s): State<UiState>,
    Add { q, lossless, grab }: Add,
) -> Result<Redirect, Response> {
    let q = q.trim();
    if q.is_empty() {
        return Err(failed(&anyhow::anyhow!("Say what to look for.")));
    }
    match s.app.social.add_wish(q, lossless, grab).await {
        Ok(_) => Ok(Wishlist::at().redirect()),
        Err(e) => Err(failed(&e)),
    }
}

pub(in crate::web) async fn remove(
    State(s): State<UiState>,
    Remove { id }: Remove,
) -> Result<Redirect, Response> {
    match s.app.social.remove_wish(id).await {
        Ok(()) => Ok(Wishlist::at().redirect()),
        Err(e) => Err(failed(&e)),
    }
}
