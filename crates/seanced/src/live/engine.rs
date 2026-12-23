//! What the engine is doing, as topics. The engine says only that something of it has changed, at least once a second
//! while anything moves, so one task looks at it for every page and tells of what differs from when it last looked.

use std::collections::HashMap;
use std::sync::Arc;

use slsk_engine::{Engine, Status};

use super::Topic;
use crate::session::Session;

pub fn follow(session: Arc<Session>) {
    tokio::spawn(async move {
        let mut changes = slsk_engine::changes();
        let mut before = None;
        loop {
            if let Some(engine) = session.engine() {
                let now = Seen::of(engine);
                super::changed(now.differs(before.as_ref()));
                before = Some(now);
            }
            if changes.changed().await.is_err() {
                return;
            }
        }
    });
}

/// The engine as it was when looked at.
struct Seen {
    account: (String, Status),
    shares: (usize, usize),
    /// Upload slots, and the speed limits.
    settings: (usize, (u64, u64)),
    /// What the status line says beyond those: the speeds, the searches made this hour, and the place in the distributed
    /// network.
    line: ((u64, u64), usize, (Option<String>, usize)),
    /// The state of each upload, by its id.
    uploads: HashMap<u64, &'static str>,
}

impl Seen {
    fn of(engine: &Engine) -> Self {
        let (parent, _, _, children) = engine.distributed();
        Self {
            account: (engine.username(), engine.status().borrow().clone()),
            shares: engine.share_counts(),
            settings: (engine.upload_slots(), engine.limits()),
            line: (
                engine.speeds(),
                engine.search_budget().0,
                (parent, children),
            ),
            uploads: engine.uploads().iter().map(|t| (t.id, t.state)).collect(),
        }
    }

    /// What is not as it was `before`, which is everything the first time.
    fn differs(&self, before: Option<&Self>) -> Vec<Topic> {
        let differs = [
            (
                Topic::Account,
                before.is_none_or(|b| b.account != self.account),
            ),
            (
                Topic::Shares,
                before.is_none_or(|b| b.shares != self.shares),
            ),
            (
                Topic::Settings,
                before.is_none_or(|b| b.settings != self.settings),
            ),
            (Topic::Network, before.is_none_or(|b| b.line != self.line)),
            (
                Topic::Uploads,
                before.is_none_or(|b| b.uploads != self.uploads),
            ),
        ];
        let differs = differs.into_iter().filter(|(_, differs)| *differs);
        differs.map(|(topic, _)| topic).collect()
    }
}
