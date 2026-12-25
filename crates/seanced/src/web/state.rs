//! What outlives a request: what goes on whether or not anybody has a page open, and what was slow to find out.

use std::sync::Arc;

use crate::App;
use crate::auth::session::Sessions;
use crate::config::Config;

mod asked;
pub(in crate::web) mod library;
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
}

impl UiState {
    pub(in crate::web) fn new(app: Arc<App>) -> Self {
        Self {
            small: library::small::Small::at(app.cfg.state_dir.join("covers")),
            config: app.cfg.clone(),
            sessions: Sessions::new(app.db.clone()),
            app,
            http: reqwest::Client::new(),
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
        let state = self.clone();
        tokio::spawn(async move {
            if let Err(e) = state.small.tidy(&state.app.library).await {
                tracing::warn!(error = %e, "could not tidy the small covers");
            }
        });
    }
}
