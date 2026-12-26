//! What an open page asks of the database, and what it is sent, as things change.

use std::io::Read as _;
use std::path::Path;
use std::time::{Duration, Instant};

use askama_datastar::escaping::get;
use axum::Router;
use axum::body::BodyDataStream;
use futures_util::StreamExt as _;
use slsk_engine::slsk_proto::RawStr;
use slsk_engine::{Engine, EngineConfig, Status};
use slsk_testserver::TestServer;
use tower::ServiceExt as _;

use super::fixture::{Service, follow};
use crate::db;
use crate::folders::{File, Folder};
use crate::web::UiState;
use crate::web::routes::__root::Tab;

mod measured;

const FILES: usize = 6;
const FILE_BYTES: usize = 6 << 20;
/// Each peer's upload limit, so every album takes minutes and stays in
/// progress through both windows.
const PEER_RATE: u64 = 96 << 10;

async fn peer(server: &TestServer, name: &str, root: &Path) -> Engine {
    let dir = root.join(name).join("Album");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..FILES {
        let data: Vec<u8> = format!("{name}/{i}:")
            .bytes()
            .cycle()
            .take(FILE_BYTES)
            .collect();
        std::fs::write(dir.join(format!("{i:02} {name}.flac")), data).unwrap();
    }
    let mut cfg = EngineConfig::new(name, "hunter2");
    cfg.server = server.address();
    cfg.listen_port = 0;
    cfg.share_dirs = vec![root.join(name)];
    cfg.state_dir = root.join(format!("{name}-state"));
    cfg.upload_limit = PEER_RATE;
    cfg.max_inbound_per_address = usize::MAX;
    std::fs::create_dir_all(&cfg.state_dir).unwrap();
    let engine = Engine::start(cfg).await.unwrap();
    let mut status = engine.status();
    tokio::time::timeout(
        Duration::from_secs(30),
        status.wait_for(|s| matches!(s, Status::LoggedIn { .. })),
    )
    .await
    .expect("peer logged in")
    .unwrap();
    while engine.share_counts().1 < FILES {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    engine
}

fn folder(name: &str) -> Folder {
    let files = (0..FILES)
        .map(|i| {
            let file = format!("{i:02} {name}.flac");
            File {
                remote: RawStr::from(format!("{name}\\Album\\{file}")),
                name: file,
                size: FILE_BYTES as u64,
                extension: "flac".into(),
                bitrate: None,
                duration: None,
                sample_rate: None,
                bit_depth: None,
            }
        })
        .collect();
    Folder {
        username: name.into(),
        path: format!("{name}\\Album"),
        remote_path: RawStr::from(format!("{name}\\Album")),
        files,
        audio_files: FILES,
        total_size: (FILES * FILE_BYTES) as u64,
        lossless: true,
        bit_depth: None,
        sample_rate: None,
        bitrate: None,
        free_slot: true,
        speed: 0,
        queue_length: 0,
        score: 0.0,
    }
}

/// A page open in a browser, which has been loaded and is followed.
pub(super) struct Open(BodyDataStream);

impl Open {
    pub(super) async fn at(router: &Router, at: &str) -> Self {
        let (_, page) = get(router, at, false, Duration::from_secs(5)).await;
        Self::of(router, at, &page).await
    }

    /// The same for a `page` that was given.
    async fn of(router: &Router, at: &str, page: &str) -> Self {
        let Ok(answer) = router.clone().oneshot(follow(at, page)).await;
        assert_eq!(answer.status(), 200);
        Self(answer.into_body().into_data_stream())
    }

    /// What it is sent in `window`.
    pub(super) async fn sent(&mut self, window: Duration) -> String {
        String::from_utf8(self.bytes(window).await).unwrap()
    }

    async fn bytes(&mut self, window: Duration) -> Vec<u8> {
        let ends = tokio::time::Instant::now() + window;
        let mut sent = Vec::new();
        while let Ok(Some(chunk)) = tokio::time::timeout_at(ends, self.0.next()).await {
            sent.extend_from_slice(&chunk.unwrap());
        }
        sent
    }
}

/// The service with `jobs` albums moving, and what keeps them so.
async fn busy(jobs: usize) -> (Service, Vec<Engine>) {
    let service = Service::start().await;
    let app = &service.app;
    let mut peers = Vec::new();
    for i in 0..jobs {
        peers.push(
            peer(
                &service.server,
                &format!("peer{i:02}"),
                &service.root.join("peers"),
            )
            .await,
        );
    }
    for i in 0..jobs {
        app.jobs
            .from_folder(&folder(&format!("peer{i:02}")), None, Vec::new())
            .await
            .unwrap();
    }
    // Every album moving before anything is measured.
    let engine = app.session.engine().unwrap().clone();
    let started = Instant::now();
    loop {
        let moving = engine
            .downloads()
            .iter()
            .filter(|d| d.state == "transferring")
            .map(|d| d.username.clone())
            .collect::<std::collections::HashSet<_>>()
            .len();
        if moving == jobs {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "only {moving} albums moving"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    (service, peers)
}

/// The ids of the elements a page was sent, in order. A tag can be over several lines, or behind the end of another.
fn elements(sent: &str) -> Vec<&str> {
    let tags = sent.split("elements <").skip(1);
    let ids = tags.filter_map(|tag| {
        let tag = match tag.strip_prefix('/') {
            Some(end) => end.split_once('>')?.1.strip_prefix('<')?,
            None => tag,
        };
        let (attributes, _) = tag.split_once('>')?;
        let (_, id) = attributes.split_once(" id=\"")?;
        id.split('"').next()
    });
    ids.collect()
}

fn alone(name: &str, test: impl Future<Output = ()>) {
    alone_in(module_path!(), name, test);
}

/// Runs `test`, which is the one of this `name` in `module`, in a process of its own: what changed is told to every page
/// of the process, and other tests change things.
pub(super) fn alone_in(module: &str, name: &str, test: impl Future<Output = ()>) {
    const ALONE: &str = "SEANCED_TEST_ALONE";
    if std::env::var_os(ALONE).is_some() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        return runtime.block_on(test);
    }
    let name = format!("{}::{name}", module.split_once("::").unwrap().1);
    let ran = std::process::Command::new(std::env::current_exe().unwrap())
        .args([&name, "--exact", "--nocapture"])
        .env(ALONE, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stdout) + String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success() && said.contains("1 passed"), "{said}");
}

/// What the database has been asked since this was last called, apart from what `Jobs` looks up every two seconds whether
/// or not a page is open.
fn asked(app: &crate::App) -> Vec<db::Asked> {
    let mut asked = app.db.asked();
    let tick = [db::JOBS_OF_STATUS, db::FILES_OF_JOBS, db::DUE_WAITING];
    asked.retain(|asked| !tick.contains(&&*asked.sql));
    asked
}

/// Its stream goes on from what was loaded to show it.
#[test]
fn a_page_is_loaded_once_as_it_opens() {
    alone("a_page_is_loaded_once_as_it_opens", async {
        let (service, _peers) = busy(0).await;
        let router = service.router();
        for tab in Tab::ALL {
            let at = tab.href();
            let (_, page) = get(&router, at, false, Duration::from_secs(5)).await;
            asked(&service.app);
            let _open = Open::of(&router, at, &page).await;
            assert_eq!(asked(&service.app), [], "{at}");
        }
    });
}

/// An engine says nothing by itself until it has read all that is shared.
#[test]
fn a_sign_in_shows_at_once_on_an_open_page() {
    alone("a_sign_in_shows_at_once_on_an_open_page", async {
        let service = Service::signed_out().await;
        let mut page = Open::at(&service.router(), "/").await;
        let session = &service.app.session;
        session.use_account("listener", "hunter2").await.unwrap();
        let sent = page.sent(Duration::from_secs(1)).await;
        assert!(sent.contains("listener"), "{sent}");
    });
}

/// It reaches the engine after the login has been told of.
#[test]
fn what_an_account_has_saved_shows_as_it_signs_in() {
    alone("what_an_account_has_saved_shows_as_it_signs_in", async {
        let service = Service::start().await;
        let app = &service.app;
        let mut page = Open::at(&service.router(), "/profile").await;
        let saved = db::save_profile(&app.db, "listener", "Kept words", None);
        saved.await.unwrap();
        let engine = app.session.engine().unwrap();
        let mut status = engine.status();
        engine.reconnect();
        status.changed().await.unwrap();
        let login = status.wait_for(|s| matches!(s, Status::LoggedIn { .. }));
        login.await.unwrap();
        let sent = page.sent(Duration::from_secs(1)).await;
        assert!(sent.contains("Kept words"), "{sent}");
    });
}

/// A download that moves is read from the engine's memory, and its page is sent what says how far it has got.
#[test]
fn a_moving_download_is_sent_alone_and_asks_nothing() {
    alone("a_moving_download_is_sent_alone_and_asks_nothing", async {
        let (service, _peers) = busy(1).await;
        let app = &service.app;
        // What moves is written down once, by the next look at the job.
        let job = app
            .db
            .run(|c| c.query_row("SELECT id FROM jobs", [], |r| r.get(0)));
        let job = job.await.unwrap();
        let moving = async || {
            let files = db::job_files(&app.db, job).await.unwrap();
            files.iter().any(|f| f.state == "transferring")
        };
        while !moving().await {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let router = service.router();
        let mut page = Open::at(&router, "/").await;
        asked(app);
        let sent = page.sent(Duration::from_secs(4)).await;
        assert_eq!(asked(app), []);
        let mut ids = elements(&sent);
        ids.retain(|id| *id != "status");
        ids.dedup();
        assert_eq!(ids, [format!("got-{job}")], "{sent}");
    });
}

/// A change to one of several jobs reads that one, and its card alone is sent.
#[test]
fn a_change_to_a_job_reads_and_sends_that_job_alone() {
    alone("a_change_to_a_job_reads_and_sends_that_job_alone", async {
        let (service, _peers) = busy(0).await;
        let app = &service.app;
        let mut jobs = Vec::new();
        for i in 0..5 {
            let url = "https://example.com/a.zip".into();
            let title = format!("Album {i}");
            let job = db::Job::new("listener".into(), title, db::Source::Url { url }, vec![]);
            db::insert_job(&app.db, &job, &[]).await.unwrap();
            let failed = db::set_status(&app.db, job.id, "failed", None);
            failed.await.unwrap();
            jobs.push(job.id);
        }
        let router = service.router();
        let mut page = Open::at(&router, "/").await;
        let full = db::set_status(&app.db, jobs[2], "failed", Some("the disk is full"));
        full.await.unwrap();
        asked(app);
        let sent = page.sent(Duration::from_secs(1)).await;
        let asked = asked(app);
        let sql: Vec<_> = asked.iter().map(|asked| &*asked.sql).collect();
        assert_eq!(sql, [db::JOB, db::JOB_FILES, db::LAST_MOVES]);
        let id = jobs[2].simple().to_string();
        for asked in &asked {
            assert!(asked.with.to_lowercase().contains(&id), "{}", asked.with);
        }
        assert_eq!(elements(&sent), [format!("job-{}", jobs[2])], "{sent}");
    });
}

/// What a running search hears, and whether a peer behind what it found is online, leave the tabs and the form alone.
#[test]
fn what_a_search_hears_reads_its_results_alone() {
    alone("what_a_search_hears_reads_its_results_alone", async {
        let (service, _peers) = busy(0).await;
        let app = &service.app;
        let mut tabs = Vec::new();
        for words in ["Some Album", "another"] {
            let tab = db::open_search_tab(&app.db, words, true).await.unwrap();
            let found = db::finish_search_tab(&app.db, tab, 1, 1, vec![folder("sharer")], None);
            found.await.unwrap();
            tabs.push(tab);
        }
        let state = UiState::new(app.clone());
        // Known, so that opening the page asks the server nothing.
        let known = async |status| {
            state.peers.status.forget("sharer");
            state.peers.status.ask("sharer", async move { Ok(status) });
            while state.peers.status.answer("sharer").is_none() {
                tokio::task::yield_now().await;
            }
        };
        known("offline").await;
        let router = crate::web::routed(state.clone());
        let mut page = Open::at(&router, &format!("/search?tab={}", tabs[0])).await;
        page.sent(Duration::from_secs(1)).await;

        asked(app);
        crate::live::changed([crate::live::Topic::Heard("some album".into())]);
        let sent = page.sent(Duration::from_secs(1)).await;
        assert_eq!(elements(&sent), [""; 0], "{sent}");
        let read = asked(app);
        let id = tabs[0].simple().to_string();
        assert_eq!(read.len(), 2, "the tab and its folders: {read:?}");
        for asked in &read {
            assert!(asked.with.to_lowercase().contains(&id), "{}", asked.with);
        }

        known("online").await;
        let sent = page.sent(Duration::from_secs(1)).await;
        assert_eq!(asked(app), []);
        let sent_ids = elements(&sent);
        assert!(!sent_ids.is_empty());
        assert!(
            sent_ids.iter().all(|id| id.starts_with("online-")),
            "{sent}"
        );
    });
}

/// A run changes the library with every album, and the list is loaded again once it ends.
#[test]
fn a_library_held_quiet_is_loaded_once_it_is_let_go() {
    alone("a_library_held_quiet_is_loaded_once_it_is_let_go", async {
        let (service, _peers) = busy(0).await;
        let app = &service.app;
        let add = async |name: &str| {
            let album = app.library.root().join(name);
            std::fs::create_dir_all(&album).unwrap();
            crate::flac::tests::wav(&album.join("01 Track.wav"), 16, 1, 100);
            app.library.rescan().await.unwrap();
        };
        add("First").await;
        let router = service.router();
        let mut page = Open::at(&router, "/library").await;
        // The list is worked out beside the page.
        page.sent(Duration::from_secs(1)).await;

        let quiet = app.library.quiet();
        add("Second").await;
        let sent = page.sent(Duration::from_secs(1)).await;
        assert_eq!(elements(&sent), [""; 0], "{sent}");

        drop(quiet);
        let sent = page.sent(Duration::from_secs(1)).await;
        assert!(sent.contains("Second") && !sent.contains("First"), "{sent}");
    });
}

/// An event is not held back until there is more to compress with it.
#[test]
fn an_event_comes_compressed_as_it_is_sent() {
    alone("an_event_comes_compressed_as_it_is_sent", async {
        let (service, _peers) = busy(0).await;
        let router = service.router();
        let (_, page) = get(&router, "/wishlist", false, Duration::from_secs(5)).await;
        let mut asks = follow("/wishlist", &page);
        let accepted = http::HeaderValue::from_static("gzip, deflate, br, zstd");
        asks.headers_mut()
            .insert(http::header::ACCEPT_ENCODING, accepted);
        let Ok(answer) = router.oneshot(asks).await;
        assert_eq!(answer.headers()[http::header::CONTENT_ENCODING], "br");
        let mut page = Open(answer.into_body().into_data_stream());
        let mut sent = Vec::new();
        for wish in ["First Album", "Second Album"] {
            service
                .app
                .social
                .add_wish(wish, true, false)
                .await
                .unwrap();
            sent.extend(page.bytes(Duration::from_secs(1)).await);
            let mut said = Vec::new();
            // The stream has not ended, which is an error once all that has come is read.
            let _ = brotli::Decompressor::new(&sent[..], 4096).read_to_end(&mut said);
            let said = String::from_utf8(said).unwrap();
            assert!(said.contains(wish), "{said}");
        }
    });
}
