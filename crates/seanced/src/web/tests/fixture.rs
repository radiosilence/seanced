//! A service for the web UI's tests: a real `App` against the in-process
//! test server, signed in, with its state under a directory of the test's own.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use slsk_engine::Status;
use slsk_testserver::TestServer;

/// What a browser asks that was just given `page` from `at`, to be sent what changes on it.
pub(super) fn follow(at: &str, page: &str) -> Request<Body> {
    let says = |name: &str| {
        let (_, rest) = page.split_once(&format!(" {name}=\"")).unwrap();
        rest.split_once('"').unwrap().0
    };
    Request::get(at)
        .header("datastar-request", "true")
        .header("last-event-id", says("data-seen"))
        .header("askamastar-ticket", says("data-ticket"))
        .body(Body::empty())
        .unwrap()
}

/// The service signed in to a server of its own. Its directory goes with it.
pub(super) struct Service {
    pub app: Arc<crate::App>,
    pub server: TestServer,
    pub root: PathBuf,
}

impl Service {
    pub async fn start() -> Self {
        Self::with(true).await
    }

    /// With no account yet, and nothing that tells of what its engine does by itself.
    #[cfg(unix)]
    pub async fn signed_out() -> Self {
        Self::with(false).await
    }

    async fn with(account: bool) -> Self {
        let root = std::env::temp_dir().join(format!("seanced-web-{}", uuid::Uuid::new_v4()));
        let server = TestServer::start().await;
        let app = app(&server, &root, account).await;
        Self { app, server, root }
    }

    pub fn router(&self) -> axum::Router {
        crate::web::routed(crate::web::UiState::new(self.app.clone()))
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The service as `main` builds it, signed in to `server` as `listener` if it
/// has an account, its library, staging and state under `root`.
async fn app(server: &TestServer, root: &Path, account: bool) -> Arc<crate::App> {
    let dirs = ["library", "incomplete", "complete", "state", "share"];
    for d in dirs {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    let path = |d: &str| root.join(d).to_string_lossy().into_owned();
    let mut settings: std::collections::HashMap<&str, String> = [
        (
            "SEAL_KEY",
            "MDEyMzQ1Njc4OTAxMjM0NTY3ODkwMTIzNDU2Nzg5MDE=".to_string(),
        ),
        ("UI_INSECURE_NO_AUTH", "1".into()),
        ("UI_ADDR", "127.0.0.1:0".into()),
        ("SLSK_SERVER", server.address()),
        ("LIBRARY_DIR", path("library")),
        ("SHARE_DIRS", path("share")),
        ("STAGING_DIR", path("incomplete")),
        ("COMPLETE_DIR", path("complete")),
        ("STATE_DIR", path("state")),
        ("LISTEN_PORT", "0".into()),
        ("MAX_INBOUND_PER_ADDRESS", "100000".into()),
    ]
    .into_iter()
    .collect();
    if account {
        settings.insert("SLSK_USERNAME", "listener".into());
        settings.insert("SLSK_PASSWORD", "hunter2".into());
    }
    let cfg = Arc::new(crate::config::Config::from_vars(|k| settings.get(k).cloned()).unwrap());
    let db = crate::db::Db::open(&root.join("state/slsk.db"))
        .await
        .unwrap();
    let sift_cfg = sift::Config {
        directory: root.join("library"),
        ..Default::default()
    };
    let importer = Arc::new(sift::Importer::new(sift_cfg));
    let library = Arc::new(
        crate::library::Library::open(
            &root.join("state/library.db"),
            importer.clone(),
            root.join("library-bin"),
        )
        .unwrap(),
    );
    let session = crate::session::Session::new(cfg.clone(), db.clone());
    session.boot().await.unwrap();
    if let Some(engine) = session.engine() {
        tokio::time::timeout(
            Duration::from_secs(30),
            engine
                .status()
                .wait_for(|s| matches!(s, Status::LoggedIn { .. })),
        )
        .await
        .expect("listener logged in")
        .unwrap();
        crate::live::engine::follow(session.clone());
    }
    let jobs = crate::jobs::Jobs::new(db.clone(), session.clone(), &cfg, importer, library.clone());
    let social = crate::social::Social::new(db.clone(), session.clone(), jobs.clone());
    let db_for_activity = db.clone();
    jobs.spawn();
    Arc::new(crate::App {
        cfg,
        db,
        session,
        jobs,
        social,
        library,
        activity: crate::activity::Activity::new(db_for_activity),
        started: chrono::Utc::now(),
    })
}
