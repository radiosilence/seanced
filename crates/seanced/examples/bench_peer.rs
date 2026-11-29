//! Times another peer from the outside, over the Soulseek protocol: how long
//! its answer to a search takes to arrive, and how long its whole share list
//! takes to arrive when browsed. The figures in docs/benchmarks.md come from
//! this, run against séanced sharing a large library on the test server.
//!
//! cargo run --release -p seanced --example bench_peer -- <server> <peer> <rounds> <query>...

use std::path::PathBuf;
use std::time::{Duration, Instant};

use slsk_engine::{Engine, EngineConfig, Status};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(server), Some(peer), Some(rounds)) = (args.next(), args.next(), args.next()) else {
        eprintln!("usage: bench_peer <server> <peer> <rounds> <query>...");
        std::process::exit(2);
    };
    let rounds: usize = rounds.parse().expect("rounds is a number");
    let queries: Vec<String> = args.collect();

    let state = std::env::temp_dir().join(format!("bench-peer-{}", std::process::id()));
    std::fs::create_dir_all(&state).expect("state dir");
    let mut cfg = EngineConfig::new("bench-client", "bench");
    cfg.server = server;
    cfg.listen_port = 0;
    cfg.share_dirs = Vec::<PathBuf>::new();
    cfg.state_dir = state.clone();
    cfg.searches_per_hour = 0;
    let engine = Engine::start(cfg).await.expect("start the client");
    tokio::time::timeout(
        Duration::from_secs(30),
        engine
            .status()
            .wait_for(|s| matches!(s, Status::LoggedIn { .. })),
    )
    .await
    .expect("the client logs in")
    .expect("status");

    let mut searches = Vec::new();
    let mut answered = 0;
    for _ in 0..rounds {
        for query in &queries {
            let started = Instant::now();
            let mut rx = engine.search(query).expect("search");
            let answer = tokio::time::timeout(Duration::from_secs(10), async {
                while let Some(r) = rx.recv().await {
                    if r.username == peer {
                        return Some(r.files.len());
                    }
                }
                None
            })
            .await;
            match answer {
                Ok(Some(files)) => {
                    searches.push(started.elapsed());
                    answered += files;
                }
                _ => eprintln!("{peer} did not answer {query:?} within ten seconds"),
            }
        }
    }

    let mut browses = Vec::new();
    let mut shared = 0;
    for _ in 0..rounds {
        let started = Instant::now();
        let dirs = engine.browse(&peer).await.expect("browse");
        browses.push(started.elapsed());
        shared = dirs.iter().map(|d| d.files.len()).sum();
    }

    println!(
        "search: {} answered of {}, {answered} files in all; {}",
        searches.len(),
        rounds * queries.len(),
        summary(&mut searches)
    );
    println!(
        "browse: {shared} files each time; {}",
        summary(&mut browses)
    );
    drop(engine);
    let _ = std::fs::remove_dir_all(state);
}

/// The median, 95th percentile, fastest and slowest, in milliseconds.
fn summary(times: &mut [Duration]) -> String {
    if times.is_empty() {
        return "no samples".into();
    }
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let at = |q: f64| times[((times.len() - 1) as f64 * q).round() as usize];
    format!(
        "median {:.1} ms, p95 {:.1} ms, min {:.1} ms, max {:.1} ms over {}",
        ms(at(0.5)),
        ms(at(0.95)),
        ms(times[0]),
        ms(times[times.len() - 1]),
        times.len()
    )
}
