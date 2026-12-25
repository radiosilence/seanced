//! What the live stream costs with a realistic page: fifteen albums
//! downloading at once, each from its own peer, through the in-process test
//! server and real sockets, while the Downloads page's stream is read.
//!
//! Ignored by default; run with
//! `cargo test --release -p seanced live_stream_cost -- --ignored --nocapture`.
//! `COST_SECS` sets each measuring window, default 30.
//!
//! It reports the stream's bytes a second as sent before compression and
//! after brotli as the service applies it (quality 5, flushed after every
//! event), the events a second, and the process's CPU over
//! a window with the stream open against one without it. The process also
//! runs the test server and the fifteen sharing peers, so the CPU figure
//! that matters is the difference.

use std::io::Write as _;
use std::time::{Duration, Instant};

use askama_datastar::escaping::get;
use axum::Router;
use slsk_engine::slsk_proto::RawStr;

use super::{Open, asked, busy, elements};
use crate::db;
use crate::web::routes::library::Library;
use crate::web::state::searches::LISTEN;

const JOBS: usize = 15;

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

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures the live stream's cost; run explicitly"]
async fn live_stream_cost() {
    let secs: u64 = std::env::var("COST_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    let window = Duration::from_secs(secs);
    let (service, _peers) = busy(JOBS).await;
    let app = &service.app;
    let engine = app.session.engine().unwrap().clone();
    let router = service.router();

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
}

/// What each page takes to open while albums move: to be loaded and drawn, and with its stream begun, which is all that a
/// browser waits for.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures what a page costs to load; run explicitly"]
async fn page_load_cost() {
    let (service, _peers) = busy(JOBS).await;
    let app = &service.app;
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
    let open = Library::showing(&open.to_string_lossy()).to_string();
    let router = service.router();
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
        let (mut page, mut both, mut asks, mut bytes) = (Vec::new(), Vec::new(), Vec::new(), 0);
        for _ in 0..200 {
            asked(app);
            let started = Instant::now();
            let (_, html) = get(&router, at, false, Duration::from_secs(5)).await;
            page.push(started.elapsed());
            let _open = Open::of(&router, at, &html).await;
            both.push(started.elapsed());
            asks.push(asked(app).len());
            bytes = html.len();
        }
        page.sort();
        both.sort();
        asks.sort();
        eprintln!(
            "{at:10.18} page {:>8.2?}  with its stream {:>8.2?}  95th {:>8.2?}  {} statements  {bytes} bytes",
            page[100], both[100], both[190], asks[100]
        );
    }
}

/// What an open search page asks and is sent while twenty peers answer over eight seconds, and then as what they have is
/// kept and the server says which of them are online.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures an open search page; run explicitly"]
async fn search_cost() {
    use slsk_engine::slsk_proto::peer::{FileEntry, SearchResponse};
    const PEERS: usize = 20;
    let (service, _peers) = busy(0).await;
    let app = &service.app;
    let (answers, heard) = tokio::sync::mpsc::channel(PEERS);
    crate::search::hear_from("album", LISTEN, heard);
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
    let router = service.router();
    let mut page = Open::at(&router, &format!("/search?tab={tab}")).await;
    asked(app);
    for (what, secs) in [("while peers answer", 9), ("as it is kept", 5)] {
        let before = service.server.statuses();
        let sent = page.sent(Duration::from_secs(secs)).await;
        let mut of: std::collections::BTreeMap<String, usize> = Default::default();
        for asked in asked(app) {
            let sql = asked.sql.split_whitespace().collect::<Vec<_>>().join(" ");
            *of.entry(sql.chars().take(90).collect()).or_default() += 1;
        }
        eprintln!(
            "{what}: {} statements, {} questions to the server, {} bytes in {} events",
            of.values().sum::<usize>(),
            service.server.statuses() - before,
            sent.len(),
            sent.matches("event:").count()
        );
        for (sql, times) in of {
            eprintln!("  {times:3} {sql}");
        }
        eprintln!("  sent: {}", elements(&sent).join(" "));
    }
    let _ = answering.await;
}
