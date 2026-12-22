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

use askama_datastar::escaping::{get, send};
use axum::Router;
use axum::body::Body;
use axum::http::Request;
use slsk_engine::slsk_proto::RawStr;
use slsk_engine::{Engine, EngineConfig, Status};
use slsk_testserver::TestServer;

use super::UiState;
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
    let sent = follow(router, "/", window).await;
    let mut encoder = brotli::CompressorWriter::new(Vec::new(), 4096, 5, 22);
    let mut events = 0;
    for event in sent.split_inclusive("\n\n") {
        events += u64::from(event.contains("event:"));
        encoder.write_all(event.as_bytes()).unwrap();
        encoder.flush().unwrap();
    }
    (sent.len() as u64, encoder.get_ref().len() as u64, events)
}

/// What a page open at `at` is sent in `window`.
async fn follow(router: &Router, at: &str, window: Duration) -> String {
    let (_, page) = get(router, at, false, Duration::from_secs(5)).await;
    let (_, seen) = page.split_once("data-seen=\"").unwrap();
    let open = Request::get(at)
        .header("datastar-request", "true")
        .header("last-event-id", seen.split('"').next().unwrap())
        .body(Body::empty())
        .unwrap();
    send(router, open, window).await.1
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

/// The kit moves a transfer between readings, and askamastar sends the element that differs: a page following a download
/// is sent the transfer it gave an id, and not the card around it.
#[tokio::test(flavor = "multi_thread")]
async fn a_moving_download_sends_its_transfer_alone() {
    let (root, _server, _peers, app) = busy(1).await;
    let router = super::routes(UiState::new(app));
    let sent = follow(&router, "/", Duration::from_secs(4)).await;
    // The card itself changes once, as the first bytes arrive and it stops saying it waits for the peer.
    let last = sent.trim_end().rsplit("\n\n").next().unwrap();
    assert!(last.contains("id=\"got-"), "{sent}");
    assert!(!last.contains("id=\"job-"), "the card with it: {sent}");
    assert!(!sent.contains("</body>"), "the page with it: {sent}");
    let _ = std::fs::remove_dir_all(&root);
}
