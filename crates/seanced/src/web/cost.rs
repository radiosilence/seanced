//! What the live stream costs with a realistic page: fifteen albums
//! downloading at once, each from its own peer, through the in-process test
//! server and real sockets, while the Downloads page's stream is read.
//!
//! Ignored by default; run with
//! `cargo test --release -p seanced live_stream_cost -- --ignored --nocapture`.
//! `COST_SECS` sets each measuring window, default 30.
//!
//! It reports the stream's bytes a second as sent before compression and
//! after the brotli the service applies (flushed after every event, as
//! `compress_events` does), the events a second, and the process's CPU over
//! a window with the stream open against one without it. The process also
//! runs the test server and the fifteen sharing peers, so the CPU figure
//! that matters is the difference.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use askama_datastar::escaping::get;
use axum::Router;
use axum::body::{Body, BodyDataStream};
use axum::http::Request;
use futures_util::StreamExt as _;
use slsk_engine::slsk_proto::RawStr;
use slsk_engine::{Engine, EngineConfig, Status};
use slsk_testserver::TestServer;
use tower::ServiceExt as _;

use super::UiState;
use crate::db;
use crate::folders::{File, Folder};

const JOBS: usize = 15;
const FILES: usize = 6;
const FILE_BYTES: usize = 6 << 20;
/// Each peer's upload limit, so every album takes minutes and stays in
/// progress through both windows.
const PEER_RATE: u64 = 96 << 10;

fn cpu() -> Duration {
    // SAFETY: getrusage writes the struct it is given and nothing else.
    let usage = unsafe {
        let mut u: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut u);
        u
    };
    let tv = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
    tv(usage.ru_utime) + tv(usage.ru_stime)
}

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

/// What the open Downloads page is sent in `window`: raw bytes, brotli bytes
/// and events.
async fn read_stream(router: &Router, window: Duration) -> (u64, u64, u64) {
    let sent = Open::at(router, "/").await.sent(window).await;
    let mut encoder = brotli::CompressorWriter::new(Vec::new(), 4096, 5, 22);
    let mut events = 0;
    for event in sent.split_inclusive("\n\n") {
        events += u64::from(event.contains("event:"));
        encoder.write_all(event.as_bytes()).unwrap();
        encoder.flush().unwrap();
    }
    (sent.len() as u64, encoder.get_ref().len() as u64, events)
}

/// A page open in a browser, which has been loaded and is followed.
struct Open(BodyDataStream);

impl Open {
    async fn at(router: &Router, at: &str) -> Self {
        let (_, page) = get(router, at, false, Duration::from_secs(5)).await;
        let (_, seen) = page.split_once("data-seen=\"").unwrap();
        let open = Request::get(at)
            .header("datastar-request", "true")
            .header("last-event-id", seen.split('"').next().unwrap())
            .body(Body::empty())
            .unwrap();
        let Ok(answer) = router.clone().oneshot(open).await;
        Self(answer.into_body().into_data_stream())
    }

    /// What it is sent in `window`.
    async fn sent(&mut self, window: Duration) -> String {
        let ends = tokio::time::Instant::now() + window;
        let mut sent = Vec::new();
        while let Ok(Some(chunk)) = tokio::time::timeout_at(ends, self.0.next()).await {
            sent.extend_from_slice(&chunk.unwrap());
        }
        String::from_utf8(sent).unwrap()
    }
}

/// The service with `jobs` albums moving, and what keeps them so.
async fn busy(jobs: usize) -> (PathBuf, TestServer, Vec<Engine>, std::sync::Arc<crate::App>) {
    let root: PathBuf = std::env::temp_dir().join(format!("slsk-cost-{}", uuid::Uuid::new_v4()));
    let server = TestServer::start().await;
    let mut peers = Vec::new();
    for i in 0..jobs {
        peers.push(peer(&server, &format!("peer{i:02}"), &root.join("peers")).await);
    }
    let app = super::fixture::app(&server, &root, "listener").await;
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
    (root, server, peers, app)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures the live stream's cost; run explicitly"]
async fn live_stream_cost() {
    let secs: u64 = std::env::var("COST_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    let window = Duration::from_secs(secs);
    let (root, _server, _peers, app) = busy(JOBS).await;
    let engine = app.session.engine().unwrap().clone();
    let router = super::routes(UiState::new(app.clone()));

    let before = cpu();
    tokio::time::sleep(window).await;
    let idle = cpu() - before;

    let before = cpu();
    let (raw, br, events) = read_stream(&router, window).await;
    let busy = cpu() - before;

    let downloading = engine
        .downloads()
        .iter()
        .filter(|d| d.state == "transferring")
        .count();
    let per_sec = |n: u64| n as f64 / window.as_secs_f64();
    let pct = |d: Duration| d.as_secs_f64() / window.as_secs_f64() * 100.0;
    eprintln!("{JOBS} albums, {downloading} files transferring at the end, {secs}s windows");
    eprintln!(
        "stream: {:.0} B/s before compression, {:.0} B/s brotli, {:.1} events/s",
        per_sec(raw),
        per_sec(br),
        per_sec(events)
    );
    eprintln!(
        "process CPU: {:.1}% of a core without the stream, {:.1}% with it: the stream costs {:.1}%",
        pct(idle),
        pct(busy),
        pct(busy) - pct(idle)
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// What one load and one drawing of each page takes while albums move, which an open page on askamastar repeats at
/// every change.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures what a page costs to load; run explicitly"]
async fn page_load_cost() {
    let (root, _server, _peers, app) = busy(JOBS).await;
    for i in 0..50 {
        let wish = format!("Artist {i} Album {i}");
        app.social.add_wish(&wish, true, false).await.unwrap();
    }
    app.db
        .run(|c| {
            c.execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
                 INSERT INTO job_events (job_id, title, version, outcome, cause, detail)
                 SELECT randomblob(16), 'Artist - Album ' || i, '0', 'failed', 'cause-' || (i % 8), 'why' FROM n;
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 14000)
                 INSERT INTO term_days (day, term, searches, matched)
                 SELECT date('now', '-' || (i % 7) || ' days'), 'word ' || (i / 7), 1 + i % 90, i % 3 FROM n;
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 14000)
                 INSERT INTO folder_days (day, folder, opens, downloads)
                 SELECT date('now', '-' || (i % 7) || ' days'), 'Music\\Artist\\Album ' || (i / 4), 1 + i % 9, i % 5 FROM n;
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 14000)
                 INSERT INTO visitor_days (day, user_key, username, events, last)
                 SELECT date('now', '-' || (i % 7) || ' days'), 'peer ' || (i / 4), 'peer ' || (i / 4), 1 + i % 40,
                        strftime('%Y-%m-%dT%H:%M:%SZ', 'now') FROM n;",
            )
        })
        .await
        .unwrap();
    let library = app.library.root().to_path_buf();
    for i in 0..2000 {
        let album = library
            .join(format!("Artist {}", i % 200))
            .join(format!("Album {i}"));
        std::fs::create_dir_all(&album).unwrap();
        crate::flac::tests::wav(&album.join("01 Track.wav"), 16, 1, 100);
    }
    app.library.rescan().await.unwrap();
    app.library.overview().await.unwrap();
    let open = library.join("Artist 1").join("Album 1");
    let open = super::page::library::Library::showing(&open.to_string_lossy()).to_string();
    let router = super::routes(UiState::new(app.clone()));
    for at in [
        "/library",
        open.as_str(),
        "/settings",
        "/wishlist",
        "/triage",
        "/uploads",
        "/bans",
        "/activity",
        "/",
    ] {
        let (mut took, mut bytes) = (Vec::new(), 0);
        for _ in 0..200 {
            let started = Instant::now();
            let wait = Duration::from_secs(5);
            let (_, page) = get(&router, at, false, wait).await;
            took.push(started.elapsed());
            bytes = page.len();
        }
        took.sort();
        eprintln!(
            "{:10.18} median {:>8.2?}  95th {:>8.2?}  {bytes} bytes",
            at, took[100], took[190]
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// What an open search page asks and is sent while twenty peers answer over eight seconds, and then as what they have is
/// kept and the server says which of them are online.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures an open search page; run explicitly"]
async fn search_cost() {
    use slsk_engine::slsk_proto::peer::{FileEntry, SearchResponse};
    const PEERS: usize = 20;
    let (root, server, _peers, app) = busy(0).await;
    let (answers, heard) = tokio::sync::mpsc::channel(PEERS);
    crate::search::hear_from("album", super::page::search::LISTEN, heard);
    let answering = tokio::spawn(async move {
        for i in 0..PEERS {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let file = |n| FileEntry {
                name: RawStr::from(format!("music\\Artist {i}\\Album {i}\\{n:02} Track.flac")),
                size: 30 << 20,
                extension: "flac".into(),
                attrs: Vec::new(),
            };
            let answer = SearchResponse {
                username: format!("peer{i:02}"),
                token: 1,
                files: (1..=10).map(file).collect(),
                slot_free: true,
                avg_speed: 1 << 20,
                queue_length: 0,
                private_files: Vec::new(),
            };
            answers.send(answer).await.unwrap();
        }
        // Held open, so that the search listens for as long as it would.
        answers
    });
    let tab = db::open_search_tab(&app.db, "album", true).await.unwrap();
    let router = super::routes(UiState::new(app.clone()));
    let mut page = Open::at(&router, &format!("/search?tab={tab}")).await;
    asked(&app);
    for (what, secs) in [("while peers answer", 9), ("as it is kept", 5)] {
        let before = server.statuses();
        let sent = page.sent(Duration::from_secs(secs)).await;
        let mut of: std::collections::BTreeMap<String, usize> = Default::default();
        for asked in asked(&app) {
            let sql = asked.sql.split_whitespace().collect::<Vec<_>>().join(" ");
            *of.entry(sql.chars().take(90).collect()).or_default() += 1;
        }
        eprintln!(
            "{what}: {} statements, {} questions to the server, {} bytes in {} events",
            of.values().sum::<usize>(),
            server.statuses() - before,
            sent.len(),
            sent.matches("event:").count()
        );
        for (sql, times) in of {
            eprintln!("  {times:3} {sql}");
        }
        eprintln!("  sent: {}", elements(&sent).join(" "));
    }
    let _ = answering.await;
    let _ = std::fs::remove_dir_all(&root);
}

/// The ids of the elements a page was sent, in order.
fn elements(sent: &str) -> Vec<&str> {
    let patches = sent.lines().filter_map(|line| {
        let (_, html) = line.split_once("elements <")?;
        let (_, id) = html.split_once(" id=\"")?;
        id.split('"').next()
    });
    patches.collect()
}

/// Runs `test`, which is the one of this `name`, in a process of its own: what changed is told to every page of the
/// process, and other tests change things.
fn alone(name: &str, test: impl Future<Output = ()>) {
    const ALONE: &str = "SEANCED_TEST_ALONE";
    if std::env::var_os(ALONE).is_some() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        return runtime.block_on(test);
    }
    let name = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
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

/// A download that moves is read from the engine's memory, and its page is sent what says how far it has got.
#[test]
fn a_moving_download_is_sent_alone_and_asks_nothing() {
    alone("a_moving_download_is_sent_alone_and_asks_nothing", async {
        let (root, _server, _peers, app) = busy(1).await;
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
        let router = super::routes(UiState::new(app.clone()));
        let mut page = Open::at(&router, "/").await;
        asked(&app);
        let sent = page.sent(Duration::from_secs(4)).await;
        assert_eq!(asked(&app), []);
        let mut ids = elements(&sent);
        ids.retain(|id| *id != "status");
        ids.dedup();
        assert_eq!(ids, [format!("got-{job}")], "{sent}");
        let _ = std::fs::remove_dir_all(&root);
    });
}

/// A change to one of several jobs reads that one, and its card alone is sent.
#[test]
fn a_change_to_a_job_reads_and_sends_that_job_alone() {
    alone("a_change_to_a_job_reads_and_sends_that_job_alone", async {
        let (root, _server, _peers, app) = busy(0).await;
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
        let router = super::routes(UiState::new(app.clone()));
        let mut page = Open::at(&router, "/").await;
        let full = db::set_status(&app.db, jobs[2], "failed", Some("the disk is full"));
        full.await.unwrap();
        asked(&app);
        let sent = page.sent(Duration::from_secs(1)).await;
        let asked = asked(&app);
        let sql: Vec<_> = asked.iter().map(|asked| &*asked.sql).collect();
        assert_eq!(sql, [db::JOB, db::JOB_FILES, db::LAST_MOVES]);
        let id = jobs[2].simple().to_string();
        for asked in &asked {
            assert!(asked.with.to_lowercase().contains(&id), "{}", asked.with);
        }
        assert_eq!(elements(&sent), [format!("job-{}", jobs[2])], "{sent}");
        let _ = std::fs::remove_dir_all(&root);
    });
}

/// What a running search hears, and whether a peer behind what it found is online, leave the tabs and the form alone.
#[test]
fn what_a_search_hears_reads_its_results_alone() {
    alone("what_a_search_hears_reads_its_results_alone", async {
        let (root, _server, _peers, app) = busy(0).await;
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
        let router = super::routes(state.clone());
        let mut page = Open::at(&router, &format!("/search?tab={}", tabs[0])).await;
        page.sent(Duration::from_secs(1)).await;

        asked(&app);
        crate::live::changed([crate::live::Topic::Heard("some album".into())]);
        let sent = page.sent(Duration::from_secs(1)).await;
        assert_eq!(elements(&sent), [""; 0], "{sent}");
        let read = asked(&app);
        let id = tabs[0].simple().to_string();
        assert_eq!(read.len(), 2, "the tab and its folders: {read:?}");
        for asked in &read {
            assert!(asked.with.to_lowercase().contains(&id), "{}", asked.with);
        }

        known("online").await;
        let sent = page.sent(Duration::from_secs(1)).await;
        assert_eq!(asked(&app), []);
        let sent_ids = elements(&sent);
        assert!(!sent_ids.is_empty());
        assert!(
            sent_ids.iter().all(|id| id.starts_with("online-")),
            "{sent}"
        );
        let _ = std::fs::remove_dir_all(&root);
    });
}

/// A run changes the library with every album, and the list is loaded again once it ends.
#[test]
fn a_library_held_quiet_is_loaded_once_it_is_let_go() {
    alone("a_library_held_quiet_is_loaded_once_it_is_let_go", async {
        let (root, _server, _peers, app) = busy(0).await;
        let add = async |name: &str| {
            let album = app.library.root().join(name);
            std::fs::create_dir_all(&album).unwrap();
            crate::flac::tests::wav(&album.join("01 Track.wav"), 16, 1, 100);
            app.library.rescan().await.unwrap();
        };
        add("First").await;
        let router = super::routes(UiState::new(app.clone()));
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
        let _ = std::fs::remove_dir_all(&root);
    });
}
