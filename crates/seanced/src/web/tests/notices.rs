//! What is told of what happens, and to whom: a browser with a page in view, or one that is sent it by web push.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::HeaderMap;
use axum::routing::post;
use parking_lot::Mutex;
use rusqlite::params;
use slsk_engine::Status;
use slsk_engine::slsk_proto::server::ToServer;
use slsk_engine::{Engine, EngineConfig};

use super::cost::{Open, alone_in};
use super::fixture::Service;
use crate::db::{self, PushTo};
use crate::folders::{File, Folder};
use crate::web::UiState;

/// Longer than something has to have waited to be news.
const TOLD: Duration = Duration::from_secs(3);

/// A vendor that takes what it is sent: the headers of each, by the browser it is for.
async fn vendor() -> (String, Arc<Mutex<Vec<(String, HeaderMap)>>>) {
    let took: Arc<Mutex<Vec<(String, HeaderMap)>>> = Arc::default();
    let keeps = took.clone();
    let takes = post(
        async move |axum::extract::Path(browser): axum::extract::Path<String>,
                    headers: HeaderMap| {
            keeps.lock().push((browser, headers));
            http::StatusCode::CREATED
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().route("/{browser}", takes);
    tokio::spawn(async move { axum::serve(listener, router).await });
    (at, took)
}

/// A browser with this sign-in, sent all but these kinds. Its public key is the one of RFC 8291's example.
async fn subscribed(service: &Service, vendor: &str, browser: &str, without: &[&str]) {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let p256dh =
        "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
    let to = PushTo {
        endpoint: format!("{vendor}/{browser}"),
        browser: browser.into(),
        p256dh: URL_SAFE_NO_PAD.decode(p256dh).unwrap(),
        auth: vec![7; 16],
        without: without.iter().map(|kind| kind.to_string()).collect(),
    };
    db::keep_push(&service.app.db, to).await.unwrap();
}

async fn message(service: &Service, from: &'static str, body: &'static str) {
    let kept = service.app.db.run(move |c| {
        c.execute(
            "INSERT INTO messages (account, peer, outgoing, body) VALUES ('listener', ?1, FALSE, ?2)",
            params![from, body],
        )
    });
    kept.await.unwrap();
}

fn keys(state: &UiState) -> Vec<String> {
    let waiting = state.notices.waiting().into_iter();
    waiting
        .map(|n| format!("{}: {}", n.title, n.detail))
        .collect()
}

/// The fixture has everybody in one browser, `dev`.
#[test]
fn a_browser_is_shown_what_happens_or_sent_it_and_not_both() {
    alone_in(
        module_path!(),
        "a_browser_is_shown_what_happens_or_sent_it_and_not_both",
        async {
            let service = Service::start().await;
            let (at, took) = vendor().await;
            let state = UiState::new(service.app.clone());
            // A browser subscribes with it, so it is there first.
            state.notices.public_key().await.unwrap();
            subscribed(&service, &at, "dev", &[]).await;
            subscribed(&service, &at, "away", &[]).await;
            subscribed(&service, &at, "deaf", &["message"]).await;
            state.notices.follow();
            let router = crate::web::routed(state.clone());

            let mut page = Open::at(&router, "/wishlist").await;
            page.sent(Duration::from_secs(1)).await;
            message(&service, "ann", "is that <b>rare</b>?").await;
            let sent = page.sent(TOLD).await;
            assert!(sent.contains("Message from ann"), "{sent}");
            assert!(sent.contains("class=\"toast news"), "{sent}");
            assert!(sent.contains("Notifications, 1"), "{sent}");
            assert!(!sent.contains("<b>rare"), "{sent}");
            let to: Vec<_> = took.lock().drain(..).collect();
            assert_eq!(to.len(), 1, "{to:?}");
            let (browser, headers) = &to[0];
            assert_eq!(browser, "away");
            assert_eq!(headers["content-encoding"], "aes128gcm");
            assert!(headers["authorization"].as_bytes().starts_with(b"vapid t="));

            // No page of it is in view any more.
            drop(page);
            tokio::time::sleep(TOLD).await;
            message(&service, "ann", "still there?").await;
            tokio::time::sleep(TOLD).await;
            let mut to: Vec<_> = took.lock().drain(..).map(|(browser, _)| browser).collect();
            to.sort();
            assert_eq!(to, ["away", "dev"]);
            assert_eq!(keys(&state), ["2 messages from ann: still there?"]);
        },
    );
}

#[test]
fn what_is_read_as_it_comes_is_told_to_nobody() {
    alone_in(
        module_path!(),
        "what_is_read_as_it_comes_is_told_to_nobody",
        async {
            let service = Service::start().await;
            let (at, took) = vendor().await;
            let state = UiState::new(service.app.clone());
            state.notices.public_key().await.unwrap();
            subscribed(&service, &at, "away", &[]).await;
            state.notices.follow();
            let router = crate::web::routed(state.clone());
            let mut page = Open::at(&router, "/chat?kind=pm&name=ann").await;
            page.sent(Duration::from_secs(1)).await;
            message(&service, "ann", "hello").await;
            let sent = page.sent(TOLD).await;
            assert!(sent.contains("hello"), "{sent}");
            assert!(!sent.contains("class=\"toast news"), "{sent}");
            assert_eq!(took.lock().len(), 0);
            assert_eq!(keys(&state), [""; 0]);
        },
    );
}

/// It is listed for as long as it is so, or until it is dismissed.
#[tokio::test(flavor = "multi_thread")]
async fn what_waits_is_what_was_not_dealt_with() {
    let service = Service::start().await;
    let app = &service.app;
    let state = UiState::new(app.clone());
    let source = || db::Source::Url {
        url: "https://example.com/a.zip".into(),
    };
    let mut jobs = Vec::new();
    for (title, status, error) in [
        ("Chosen", "review", None),
        ("Broken", "failed", Some("the disk is full")),
        ("Fine", "imported", None),
    ] {
        let job = db::Job::new("listener".into(), title.into(), source(), vec![]);
        db::insert_job(&app.db, &job, &[]).await.unwrap();
        db::set_status(&app.db, job.id, status, error)
            .await
            .unwrap();
        jobs.push(job.id);
    }
    for (query, grab) in [("rare", false), ("rarer", true)] {
        app.social.add_wish(query, true, grab).await.unwrap();
    }
    let found = app.db.run(|c| c.execute("UPDATE wishes SET found = 2", []));
    found.await.unwrap();
    state.notices.look().await;
    let mut waiting = keys(&state);
    waiting.sort();
    assert_eq!(
        waiting,
        [
            "Broken: the disk is full",
            "Chosen: Needs a choice of release.",
            "rare: 2 copies found.",
        ]
    );

    for listed in state.notices.waiting().into_iter().filter_map(|n| n.listed) {
        state.notices.dismiss(listed.0, &listed.1).await.unwrap();
    }
    assert_eq!(keys(&state), ["Chosen: Needs a choice of release."]);

    // It is news again if it fails again.
    for status in ["downloading", "failed"] {
        let moved = db::set_status(&app.db, jobs[1], status, Some("no copies left"));
        moved.await.unwrap();
    }
    state.notices.look().await;
    assert!(keys(&state).contains(&"Broken: no copies left".to_string()));
}

/// The answer goes out by itself, so there is nothing for anybody to read. What it cannot answer is left to a person.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_is_answered_or_somebody_is_told_to() {
    let service = Service::start().await;
    let app = &service.app;
    let mut cfg = EngineConfig::new("holder", "hunter2");
    cfg.server = service.server.address();
    cfg.listen_port = 0;
    cfg.state_dir = service.root.join("holder");
    std::fs::create_dir_all(&cfg.state_dir).unwrap();
    let holder = Engine::start(cfg).await.unwrap();
    let mut status = holder.status();
    status
        .wait_for(|s| matches!(s, Status::LoggedIn { .. }))
        .await
        .unwrap();
    app.social.spawn();
    let name = "01 Track.flac".to_string();
    let folder = Folder {
        username: "holder".into(),
        path: "music\\Album".into(),
        remote_path: "music\\Album".to_string().into(),
        files: vec![File {
            remote: format!("music\\Album\\{name}").into(),
            name,
            extension: "flac".into(),
            size: 4,
            bitrate: None,
            duration: None,
            sample_rate: None,
            bit_depth: None,
        }],
        audio_files: 1,
        total_size: 4,
        lossless: true,
        bit_depth: None,
        sample_rate: None,
        bitrate: None,
        free_slot: true,
        speed: 0,
        queue_length: 0,
        score: 0.0,
    };
    let job = app.jobs.from_folder(&folder, None, Vec::new());
    job.await.unwrap();
    let until = async |holds: &dyn Fn() -> bool| {
        for _ in 0..100 {
            if holds() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("it never came to be so");
    };
    until(&|| app.social.holds_back("holder")).await;

    let state = UiState::new(app.clone());
    let says = |message: &str| {
        let said = holder.send(ToServer::MessageUser {
            username: "listener".into(),
            message: message.into(),
        });
        said.unwrap();
    };
    let thread = async |lines: usize| {
        for _ in 0..100 {
            let thread = app.social.messages("holder", 10).await.unwrap();
            if thread.len() == lines {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the thread never had {lines} lines");
    };
    says("Bot check: type \"ABBCCC\" in this chat");
    thread(2).await;
    state.notices.look().await;
    assert_eq!(keys(&state), [""; 0]);

    says("Bot check: what is two and two?");
    thread(3).await;
    state.notices.look().await;
    assert_eq!(
        keys(&state),
        ["holder may be waiting for an answer: Bot check: what is two and two?"]
    );
}
