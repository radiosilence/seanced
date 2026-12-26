//! What outlives a request: what goes on whether or not anybody has a page open, and what was slow to find out.

use std::ops::Deref;
use std::sync::Arc;

use axum::extract::{FromRequestParts, State};
use axum::http::StatusCode;
use axum::http::request::Parts;

use crate::App;
use crate::auth::session::{Session, Sessions};
use crate::config::Config;

use notices::looking::Browser;

mod asked;
pub(in crate::web) mod library;
pub(in crate::web) mod notices;
pub(in crate::web) mod own;
pub(in crate::web) mod peers;
pub(in crate::web) mod searches;

#[derive(Clone)]
pub struct UiState {
    pub app: Arc<App>,
    pub config: Arc<Config>,
    pub sessions: Sessions,
    pub http: reqwest::Client,
    /// What is done to the library in the background.
    pub(in crate::web) runs: library::runs::Runs,
    /// What pages show of the library.
    pub(in crate::web) shelf: library::shelf::Shelf,
    /// The small covers its lists show.
    pub(in crate::web) small: library::small::Small,
    /// Album art previewed and not yet applied.
    pub(in crate::web) art: library::art::ArtStash,
    /// This account's own share listing, read from the index.
    pub(in crate::web) own: own::Own,
    /// What is asked of peers and the server about them.
    pub(in crate::web) peers: peers::Peers,
    /// What waits for somebody, and what has just happened.
    pub(in crate::web) notices: notices::Notices,
}

/// Whoever asks for a page: what it is loaded from, and the browser that they are in.
#[derive(Clone)]
pub struct Visitor {
    state: State<UiState>,
    pub(in crate::web) browser: Browser,
}

impl Deref for Visitor {
    type Target = State<UiState>;

    fn deref(&self) -> &State<UiState> {
        &self.state
    }
}

/// Behind the session layer, which every page is.
impl FromRequestParts<UiState> for Visitor {
    type Rejection = StatusCode;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &UiState,
    ) -> Result<Self, Self::Rejection> {
        let session = parts.extensions.get::<Session>();
        let session = session.ok_or(StatusCode::UNAUTHORIZED)?;
        Ok(Self {
            state: State(state.clone()),
            browser: Browser(session.id_hash.clone()),
        })
    }
}

impl UiState {
    pub(in crate::web) fn new(app: Arc<App>) -> Self {
        let http = reqwest::Client::new();
        Self {
            notices: notices::Notices::new(app.clone(), http.clone()),
            small: library::small::Small::at(app.cfg.state_dir.join("covers")),
            config: app.cfg.clone(),
            sessions: Sessions::new(app.db.clone()),
            app,
            http,
            runs: library::runs::Runs::new(),
            shelf: Default::default(),
            art: Default::default(),
            own: Default::default(),
            peers: Default::default(),
        }
    }

    /// Goes on with what was left to do when the app last stopped.
    pub(in crate::web) fn resume(&self) {
        library::runs::resume(self);
        self.notices.follow();
        let state = self.clone();
        tokio::spawn(async move {
            if let Err(e) = state.small.tidy(&state.app.library).await {
                tracing::warn!(error = %e, "could not tidy the small covers");
            }
        });
    }
}
