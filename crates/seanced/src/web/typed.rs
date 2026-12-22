//! The pages on askamastar, asked for as a browser asks: an action works as a plain form, is refused from another site,
//! and shows on a page already open without that page being sent again.

use std::time::Duration;

use askama_datastar::escaping::{get, send};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use slsk_testserver::TestServer;

use super::UiState;

/// A form posted from a page of `site`, by a browser that has not run Datastar.
fn form(at: &str, fields: &[(&str, &str)], site: &str) -> Request<Body> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish();
    Request::post(at)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("sec-fetch-site", site)
        .body(Body::from(body))
        .unwrap()
}

/// What an action answers, and what a page open at `at` as it is asked for is sent.
async fn open_during(router: &Router, at: &str, action: Request<Body>) -> (StatusCode, String) {
    let wait = Duration::from_secs(3);
    let (_, page) = get(router, at, false, wait).await;
    let (_, seen) = page.split_once("data-seen=\"").unwrap();
    let open = Request::get(at)
        .header("datastar-request", "true")
        .header("last-event-id", seen.split('"').next().unwrap())
        .body(Body::empty())
        .unwrap();
    let asked = async {
        // Once the page is being followed.
        tokio::time::sleep(Duration::from_secs(1)).await;
        send(router, action, wait).await
    };
    let ((_, sent), (status, _)) = tokio::join!(send(router, open, wait), asked);
    (status, sent)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_form_works_without_scripts_from_this_site_alone_and_shows_on_an_open_page() {
    let root = std::env::temp_dir().join(format!("slsk-typed-{}", uuid::Uuid::new_v4()));
    let server = TestServer::start().await;
    let app = super::fixture::app(&server, &root, "listener").await;
    let router = super::routes(UiState::new(app.clone()));
    let wait = Duration::from_secs(5);

    let wish = |site| form("/wishlist/add", &[("q", "Burial Untrue")], site);
    let (status, _) = send(&router, wish("cross-site"), wait).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(app.social.wishes().await.unwrap().is_empty());

    let (status, sent) = open_during(&router, "/wishlist", wish("same-origin")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let wishes = app.social.wishes().await.unwrap();
    let [wish] = wishes.as_slice() else {
        panic!("one wish: {}", wishes.len());
    };
    assert!(!wish.lossless && !wish.grab, "neither box was ticked");
    assert!(sent.contains("Burial Untrue"), "{sent}");
    assert!(!sent.contains("</body>"), "only what changed: {sent}");

    let limits = form(
        "/settings/limits",
        &[("up", "10"), ("down", "20")],
        "same-origin",
    );
    let (status, sent) = open_during(&router, "/settings", limits).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let engine = app.session.engine().unwrap();
    assert_eq!(engine.limits(), (10 << 10, 20 << 10));
    assert!(sent.contains("down 20"), "{sent}");

    let like = form(
        "/settings/interest",
        &[("item", "dub techno"), ("liked", "true")],
        "same-origin",
    );
    let (status, sent) = open_during(&router, "/settings", like).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(sent.contains("dub techno</span>"), "{sent}");

    let ban = form(
        "/bans/patterns/add",
        &[("pattern", "^spam$")],
        "same-origin",
    );
    let (status, sent) = open_during(&router, "/bans", ban).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(sent.contains("^spam$</code>"), "{sent}");
    assert!(!sent.contains("</body>"), "only what changed: {sent}");
    let _ = std::fs::remove_dir_all(&root);
}
