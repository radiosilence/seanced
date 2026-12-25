//! The pages on askamastar, asked for as a browser asks: an action works as a plain form, is refused from another site,
//! and shows on a page already open without that page being sent again.

use std::time::Duration;

use askama_datastar::escaping::{get, send};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};

use super::drawn::presses;
use super::fixture::{Service, follow};
use crate::db;
use crate::web::UiState;
use crate::web::routes::library::{Library, slot_of};
use crate::web::state::library::shelf::{Files, Shelf, folder};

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
    let open = follow(at, &page);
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
    let service = Service::start().await;
    let app = &service.app;
    let router = service.router();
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
}

/// Every form an album in the library opens onto, and what an action over it leaves on an open page.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_album_is_acted_on_and_the_open_list_follows() {
    let service = Service::start().await;
    let app = &service.app;
    let album = app.library.root().join("Burial").join("Untrue & more");
    std::fs::create_dir_all(&album).unwrap();
    crate::flac::tests::wav(&album.join("01 Archangel.wav"), 16, 2, 20_000);
    app.library.rescan().await.unwrap();
    let router = service.router();
    let wait = Duration::from_secs(5);
    let path = album.to_string_lossy().into_owned();
    let open = Library::showing(&path).to_string();
    let slot = slot_of(&path);

    let (status, page) = get(&router, &open, false, wait).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("01 Archangel.wav"), "opened in its row");
    // The list is a form, and a form written inside another is dropped by the browser.
    let list = page.split_once("id=\"lib-sel\"").unwrap().1;
    let list = list.split_once("</form>").unwrap().0;
    assert!(!list.contains("<form"), "no form within the list: {list}");
    assert!(page.contains(&format!("<form id=\"{slot}-one\">")));

    // Each thing asked for lands in a region the open album has.
    let q = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("path", &path)
        .finish();
    for (at, region) in [
        ("/library/album/releases", "retag"),
        ("/library/album/edit", "edit"),
        ("/library/album/art", "art"),
    ] {
        let (status, form) = get(&router, &format!("{at}?{q}"), true, wait).await;
        assert_eq!(status, StatusCode::OK, "{at}");
        let region = format!("id=\"{slot}-{region}\"");
        assert!(page.contains(&region) && form.contains(&region), "{form}");
    }
    let one = [("path", path.as_str()), ("slot", slot.as_str())];
    let (_, preview) = send(
        &router,
        form("/library/preview/bin", &one, "same-origin"),
        wait,
    )
    .await;
    assert!(preview.contains("/library/apply/bin"), "{preview}");

    let (status, _) = send(&router, form("/library/convert", &one, "cross-site"), wait).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let convert = form("/library/convert", &one, "same-origin");
    let (status, sent) = open_during(&router, &open, convert).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "it stays where it is");
    assert!(sent.contains("1 file converted"), "the run: {sent}");
    assert!(
        sent.contains("01 Archangel.flac"),
        "the album after it: {sent}"
    );
    // A form filled from the files as they were would write that back.
    let asked = |page: &str| {
        let (_, rest) = page.split_once(&format!("{slot}-asked-")).unwrap();
        rest.split('"').next().unwrap().to_string()
    };
    assert_ne!(asked(&page), asked(&sent), "what was asked for is closed");

    // A cover put there by another program is in no index.
    let before = folder(&path).await;
    std::fs::write(album.join("cover.jpg"), "one").unwrap();
    let with = folder(&path).await;
    std::fs::write(album.join("cover.jpg"), "other").unwrap();
    assert!(before != with && with != folder(&path).await);
    assert!(!sent.contains("</body>"), "only what changed: {sent}");
}

/// A long album is shown as the index has it while its files are read. They are the same files in the same order, and
/// what was asked for of the album stays open as they arrive.
#[tokio::test(flavor = "multi_thread")]
async fn an_album_is_shown_from_the_index_until_its_files_are_read() {
    let service = Service::start().await;
    let library = &service.app.library;
    let album = library.root().join("Burial").join("Untrue");
    std::fs::create_dir_all(&album).unwrap();
    for file in ["02 Near Dark.wav", "01 Archangel.wav"] {
        crate::flac::tests::wav(&album.join(file), 16, 2, 20_000);
    }
    library.rescan().await.unwrap();
    let state = UiState::new(service.app.clone());
    let path = album.to_string_lossy().into_owned();

    let first = Shelf::indexed(&state, &path, folder(&path).await).await;
    let first = first.unwrap();
    let mut then = Shelf::files(&state, &path).await.unwrap();
    for _ in 0..100 {
        if then.read {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        then = Shelf::files(&state, &path).await.unwrap();
    }
    assert!(!first.read && then.read);
    let files = |f: &Files| f.tracks.iter().map(|t| t.path.clone()).collect::<Vec<_>>();
    assert_eq!(files(&first).len(), 2);
    assert_eq!(files(&first), files(&then));
    assert_eq!(first.version, then.version);
}

/// A long library opens on the head of its list. An album that is opened in the rest is in one piece of that, which is
/// all that the page then asks for: the others are as they were.
#[tokio::test(flavor = "multi_thread")]
async fn an_album_opened_far_down_the_library_changes_one_piece_of_it() {
    let service = Service::start().await;
    let library = &service.app.library;
    let album = |n: usize| library.root().join("Artist").join(format!("Album {n:03}"));
    for n in 0..150 {
        std::fs::create_dir_all(album(n)).unwrap();
        crate::flac::tests::wav(&album(n).join("01 Track.wav"), 16, 1, 100);
    }
    library.rescan().await.unwrap();
    let router = service.router();
    let page = async |at: &str| get(&router, at, false, Duration::from_secs(5)).await.1;
    let rows = |html: &str| html.matches("<li id=\"r").count();
    let after = |html: &str, what: &str| html.split_once(what).unwrap().1.to_owned();
    let quoted = |html: &str, what: &str| after(html, what).split_once('"').unwrap().0.to_owned();
    // The page, all of it where its link leads, and the version by which it knows that from another.
    let read = async |at: &str| {
        let head = page(at).await;
        let link = after(&head, "id=\"lib-more\"");
        let whole = page(&quoted(&link, "href=\"").replace("&#38;", "&")).await;
        assert!(!after(&whole, "id=\"lib-more\"").contains("data-visit=\"rest\""));
        (head, whole, quoted(&link, "data-version=\""))
    };

    let (head, whole, version) = read("/library").await;
    assert_eq!((rows(&head), rows(&whole)), (78, 150));
    let one = album(140).to_string_lossy().into_owned();
    let two = album(100).to_string_lossy().into_owned();
    let slot = slot_of(&one);
    let at = Library::showing(&one);
    let (head_one, whole_one, version_one) = read(&at.to_string()).await;
    let (_, whole_two, _) = read(&format!("{at}&{}", album_field(&two))).await;

    let differ = |was: &str, is: &str| {
        let pieces = |html: &str| -> Vec<String> {
            let rest = after(html, "id=\"rest\"");
            let rest = rest.split_once("id=\"lib-more\"").unwrap().0;
            rest.split("<ul class=\"rows [")
                .map(str::to_owned)
                .collect()
        };
        let (was, is) = (pieces(was), pieces(is));
        assert_eq!((was.len(), is.len()), (4, 4));
        was.iter().zip(&is).filter(|(was, is)| was != is).count()
    };
    assert_ne!(version, version_one);
    let list = |html: &str| quoted(html, "data-list=\"");
    assert_eq!(list(&head), list(&head_one));
    assert_eq!(differ(&whole, &whole_one), 1);
    assert_eq!(differ(&whole_one, &whole_two), 1, "whatever else is open");
    // What it sends is outside the list, and so on the page before its row is.
    assert_eq!(rows(&head_one), 78);
    assert!(head_one.contains(&format!("<form id=\"{slot}-one\">")));
    assert!(head_one.contains(&format!("<form id=\"{slot}-shut\"")));

    // One that is gone is so from its piece, and the rest of them stay in theirs.
    std::fs::remove_dir_all(album(120)).unwrap();
    library.rescan().await.unwrap();
    let fewer = loop {
        let (_, fewer, _) = read("/library").await;
        if rows(&fewer) == 149 {
            break fewer;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(differ(&whole, &fewer), 1);
}

/// The path of each album in a large library is more than a form may hold elsewhere.
#[tokio::test(flavor = "multi_thread")]
async fn every_album_can_be_ticked_at_once() {
    let service = Service::start().await;
    let router = service.router();
    let path = "x".repeat(400);
    let ticked = vec![("path", path.as_str()); 10_000];
    for at in ["edit", "preview/refile", "apply/refile", "convert"] {
        let asked = form(&format!("/library/{at}"), &ticked, "same-origin");
        let (status, _) = send(&router, asked, Duration::from_secs(5)).await;
        assert_ne!(status, StatusCode::PAYLOAD_TOO_LARGE, "{at}");
    }
}

fn album_field(path: &str) -> String {
    let mut field = url::form_urlencoded::Serializer::new(String::new());
    field.append_pair("album", path).finish()
}

/// A preview draws all that applying it needs, whether or not something goes with an album.
#[tokio::test(flavor = "multi_thread")]
async fn a_preview_is_applied_as_it_is_drawn() {
    let service = Service::start().await;
    let library = &service.app.library;
    let album = library.root().join("Album");
    std::fs::create_dir_all(&album).unwrap();
    crate::flac::tests::wav(&album.join("01 Archangel.wav"), 16, 2, 20_000);
    library.rescan().await.unwrap();
    let router = service.router();
    let wait = Duration::from_secs(5);
    let path = album.to_string_lossy().into_owned();
    let slot = slot_of(&path);
    let apply = async |action: &str, typed: &[(&str, &str)]| {
        let one = [("path", path.as_str()), ("slot", slot.as_str())];
        let asked = [one.as_slice(), typed].concat();
        let preview = form(&format!("/library/preview/{action}"), &asked, "same-origin");
        let (_, preview) = send(&router, preview, wait).await;
        // What comes after the form is put into it.
        let mut pressed = presses(&preview.replace("</form>", ""));
        let apply = format!("/library/apply/{action}");
        let press = pressed.iter_mut().find(|press| press.to == apply).unwrap();
        // The only copy of an album is left for a person to tick.
        if !press.fields.iter().any(|(name, _)| name == "path") {
            press.fields.push(("path".into(), path.clone()));
        }
        let (status, sent) = send(&router, press.request(), wait).await;
        assert_eq!(status, StatusCode::OK, "{action}: {sent}");
        get(&router, "/library", false, wait).await.1
    };
    let page = apply("edit", &[("a-album", "Untrue & more")]).await;
    assert!(page.contains("Untrue &#38; more"), "{page}");
    let page = apply("bin", &[]).await;
    assert!(!page.contains("Untrue"), "{page}");
    assert!(!album.exists());
}

/// An action that is not done says why, and one that is leads back to the page it was sent from.
#[tokio::test(flavor = "multi_thread")]
async fn an_action_says_why_it_was_refused_and_leads_back_when_it_was_not() {
    let service = Service::start().await;
    let app = &service.app;
    let router = service.router();
    let wait = Duration::from_secs(5);

    let nothing = || form("/wishlist/add", &[("q", " ")], "same-origin");
    let (status, words) = send(&router, nothing(), wait).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(words, "Say what to look for.");
    let mut in_place = nothing();
    let headers = in_place.headers_mut();
    headers.insert("datastar-request", "true".parse().unwrap());
    let (_, event) = send(&router, in_place, wait).await;
    assert!(event.contains("text Say what to look for."), "{event}");

    // The profile comes as multipart, for its picture.
    let profile = |site: &str, in_place: bool| {
        let part = "--b\r\ncontent-disposition: form-data; name=\"description\"\r\n\r\nDub and dubstep\r\n--b--\r\n";
        let request = Request::post("/profile")
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
            .header(header::REFERER, "http://seanced.test/profile")
            .header("sec-fetch-site", site);
        let request = if in_place {
            request.header("datastar-request", "true")
        } else {
            request
        };
        request.body(Body::from(part)).unwrap()
    };
    let engine = app.session.engine().unwrap();
    let before = engine.profile().description;
    let (status, _) = send(&router, profile("cross-site", true), wait).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(engine.profile().description, before);
    let (status, _) = send(&router, profile("same-origin", false), wait).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(engine.profile().description, "Dub and dubstep");
    let (_, event) = send(&router, profile("same-origin", true), wait).await;
    assert!(
        event.contains("to /profile") && event.contains("text Profile saved."),
        "{event}"
    );
}

/// askamastar keeps what somebody types, while another window changes the same thing, in the forms of its actions alone.
#[tokio::test(flavor = "multi_thread")]
async fn what_two_windows_can_change_is_in_the_form_of_an_action() {
    let router = Service::start().await.router();
    for at in ["/profile", "/settings"] {
        let (_, page) = get(&router, at, false, Duration::from_secs(5)).await;
        // Up to the first thing in it, since what it is sent by has a `>` of its own.
        let forms = page
            .split("<form")
            .skip(1)
            .map(|form| form.split('<').next().unwrap());
        let posts: Vec<_> = forms
            .filter(|form| form.contains("method=\"post\""))
            .collect();
        assert!(!posts.is_empty(), "{page}");
        for form in posts {
            assert!(form.contains("data-preserve-attr"), "{at}: <form{form}");
        }
    }
}

/// "Mark complete" comes once a file has arrived. Whoever has another button focused then still has.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_is_known_by_what_it_does() {
    let service = Service::start().await;
    let app = &service.app;
    let router = service.router();

    let source = db::Source::Soulseek {
        username: "ann".into(),
        folder: "Album".into(),
        folder_raw: b"Album".to_vec(),
    };
    let job = db::Job::new("listener".into(), "Album".into(), source, vec![]);
    let file = |name: &str| db::JobFile {
        job_id: job.id,
        peer: "ann".into(),
        remote: format!("Album\\{name}.flac").into_bytes(),
        size: 1,
        subdir: String::new(),
        state: "queued".into(),
        error: None,
    };
    let files = [file("1"), file("2")];
    db::insert_job(&app.db, &job, &files).await.unwrap();
    let arrived = db::set_file_state(&app.db, job.id, "ann", &files[0].remote, "completed", None);
    arrived.await.unwrap();
    let (_, page) = get(&router, "/", false, Duration::from_secs(5)).await;
    let steps = page.split("<button").skip(1).filter_map(|button| {
        let (tag, _) = button.split_once('>')?;
        let (_, step) = tag.split_once(&format!("id=\"/jobs/{}/", job.id))?;
        step.split('"').next()
    });
    let steps: Vec<_> = steps.collect();
    assert_eq!(steps, ["cancel", "finish", "scam", "remove"]);
}

/// A name completed by a phone's keyboard ends in a space, and a download removed from its own page has no history.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_for_somebody_misspelt_or_something_gone_is_still_a_page() {
    let service = Service::start().await;
    let _app = &service.app;
    let router = service.router();
    let wait = Duration::from_secs(5);

    let (_, chat) = get(&router, "/chat?kind=pm&name=alice+", false, wait).await;
    assert!(chat.contains("\"/chat/pm/alice/say\""), "{chat}");
    let (_, blank) = get(&router, "/chat?kind=pm&name=+", false, wait).await;
    assert!(!blank.contains("/say\""), "{blank}");

    let gone = format!("/jobs/{}", uuid::Uuid::new_v4());
    let (status, job) = get(&router, &gone, false, wait).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        job.contains("Nothing is known of this job") && job.contains("← Downloads"),
        "{job}"
    );
}
