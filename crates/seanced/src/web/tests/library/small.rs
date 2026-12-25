//! The small covers beside albums in a list.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use askama_datastar::escaping::get;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use tower::ServiceExt as _;

use crate::art::{Target, dimensions, mime_of};
use crate::db;
use crate::library::Library;
use crate::web::state::library::key;
use crate::web::tests::fixture::Service;

fn picture(width: u32, height: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(width, height)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

async fn ask(router: &Router, at: &str, has: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let request = Request::get(at).header(header::IF_NONE_MATCH, has);
    let request = request.body(Body::empty()).unwrap();
    let Ok(answer) = router.clone().oneshot(request).await;
    let (parts, body) = answer.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    (parts.status, parts.headers, body.to_vec())
}

/// An album of one track, which was last written an hour ago. Answers its path with the platform's separators, as the
/// library has it.
pub(super) fn album(at: &Path) -> String {
    let at: PathBuf = at.components().collect();
    std::fs::create_dir_all(&at).unwrap();
    let track = at.join("01 Track.wav");
    crate::flac::tests::wav(&track, 16, 1, 100);
    let track = std::fs::File::options().write(true).open(track).unwrap();
    let hour = Duration::from_secs(3600);
    track.set_modified(SystemTime::now() - hour).unwrap();
    at.to_string_lossy().into_owned()
}

fn job(title: &str) -> db::Job {
    let source = db::Source::Soulseek {
        username: "ann".into(),
        folder: title.into(),
        folder_raw: title.into(),
    };
    db::Job::new("listener".into(), title.into(), source, vec![])
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_has_its_cover_small_until_the_folder_changes() {
    let service = Service::start().await;
    let library = &service.app.library;
    let router = service.router();
    let root = library.root();
    let (with, without) = (root.join("Burial/Untrue"), root.join("Burial/Kindred"));
    let (path, bare) = (album(&with), album(&without));
    std::fs::write(with.join("cover.png"), picture(400, 300)).unwrap();
    library.rescan().await.unwrap();

    let address = async || {
        let (_, page) = get(&router, "/library", false, Duration::from_secs(5)).await;
        let named = format!("/library/cover/{}", key(&path));
        let (_, rest) = page.split_once(&named).expect("the row has its cover");
        format!("{named}{}", rest.split('"').next().unwrap())
    };
    let at = address().await;
    let (status, about, small) = ask(&router, &at, "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(about[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(dimensions(&small), Some((168, 126)));
    let kept = service.root.join("state/covers").join(key(&path));
    assert!(kept.exists(), "the next browser is given the same");

    let tag = about[header::ETAG].to_str().unwrap();
    let (status, _, nothing) = ask(&router, &at, tag).await;
    assert_eq!((status, nothing.len()), (StatusCode::NOT_MODIFIED, 0));

    // A cover beside the music is in no index, so the row is told of it otherwise.
    let image = library.prepare_art(&picture(90, 90)).unwrap();
    let beside = Target {
        embed: false,
        file: true,
    };
    library.set_art(&path, &image, beside, true).await.unwrap();
    assert_ne!(address().await, at, "an open page asks for the new one");
    let (status, _, small) = ask(&router, &at, tag).await;
    assert_eq!(
        (status, dimensions(&small)),
        (StatusCode::OK, Some((90, 90)))
    );

    let bare = format!("/library/cover/{}", key(&bare));
    let (status, _, clear) = ask(&router, &bare, "").await;
    assert_eq!(
        (status, mime_of(&clear)),
        (StatusCode::OK, Some("image/gif"))
    );
    assert_eq!(dimensions(&clear), None);

    // The time that it was written outlives the service, so no row goes back to the picture before it.
    let changed = library.art_changed_in(&[path.as_str()]).await.unwrap();
    let again = Library::open(
        &service.root.join("state/library.db"),
        Arc::new(sift::Importer::new(sift::Config::default())),
        service.root.join("library-bin"),
    );
    let again = again
        .unwrap()
        .art_changed_in(&[path.as_str()])
        .await
        .unwrap();
    assert_eq!(again, changed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cover_that_cannot_be_told_is_asked_for_again() {
    let service = Service::start().await;
    let library = &service.app.library;
    let router = service.router();
    let [broken, odd, vast] =
        ["Untrue", "Kindred", "Tunes"].map(|name| library.root().join("Burial").join(name));
    let (unread, undecoded, unbounded) = (album(&broken), album(&odd), album(&vast));
    std::fs::write(odd.join("cover.jpg"), "not a picture").unwrap();
    library.rescan().await.unwrap();
    let large = std::fs::File::create(vast.join("cover.jpg")).unwrap();
    large.set_len(crate::art::MAX_BYTES as u64 + 1).unwrap();
    let refused = library.cover(&unbounded).await.unwrap_err().to_string();
    assert!(
        refused.contains("more than"),
        "it is not read at all: {refused}"
    );
    // It goes bad under the index, as on a disk that fails.
    std::fs::write(broken.join("01 Track.wav"), "not music").unwrap();

    for path in [&unread, &undecoded, &unbounded, "/moved"] {
        let at = format!("/library/cover/{}", key(path));
        let (status, about, clear) = ask(&router, &at, "").await;
        assert_eq!(
            (status, mime_of(&clear)),
            (StatusCode::OK, Some("image/gif")),
            "{path}"
        );
        assert_eq!(
            about[header::CACHE_CONTROL],
            "private, max-age=300",
            "{path}"
        );
        assert!(
            !service.root.join("state/covers").join(key(path)).exists(),
            "{path}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cover_stays_as_albums_beneath_its_own_come() {
    let service = Service::start().await;
    let library = &service.app.library;
    let router = service.router();
    let loose = album(library.root());
    library.rescan().await.unwrap();
    let at = format!("/library/cover/{}", key(&loose));
    let (_, about, _) = ask(&router, &at, "").await;
    album(&library.root().join("Burial/Untrue"));
    let (status, ..) = ask(&router, &at, about[header::ETAG].to_str().unwrap()).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_ask_for_the_cover_that_the_library_does() {
    let service = Service::start().await;
    let library = &service.app.library;
    let router = service.router();
    let path = album(&library.root().join("Burial/Untrue"));
    library.rescan().await.unwrap();
    let (here, moved) = (job("Untrue"), job("Kindred"));
    for (job, path) in [(&here, path.as_str()), (&moved, "/moved")] {
        db::insert_job(&service.app.db, job, &[]).await.unwrap();
        db::set_imported(&service.app.db, job.id, path)
            .await
            .unwrap();
    }
    let covers = async |at: &str| {
        let (_, page) = get(&router, at, false, Duration::from_secs(5)).await;
        let covers = page.split("/library/cover/").skip(1);
        covers
            .map(|c| c.split('"').next().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let shown = covers("/").await;
    assert_eq!(
        shown.len(),
        1,
        "the one that moved has no picture to fail: {shown:?}"
    );
    assert_eq!(shown, covers("/library").await);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_covers_of_albums_that_are_gone_are_deleted() {
    let service = Service::start().await;
    let library = &service.app.library;
    let path = album(&library.root().join("Burial/Untrue"));
    library.rescan().await.unwrap();
    let dir = service.root.join("state/covers");
    let small = crate::web::state::library::small::Small::at(dir.clone());
    small.tidy(library).await.expect("there are none yet");

    std::fs::create_dir_all(&dir).unwrap();
    for name in [key(&path), key("/moved"), format!("{}.half", key(&path))] {
        std::fs::write(dir.join(name), "").unwrap();
    }
    small.tidy(library).await.unwrap();
    let left = std::fs::read_dir(&dir).unwrap();
    let left: Vec<_> = left.map(|f| f.unwrap().file_name()).collect();
    assert_eq!(left, [key(&path).as_str()]);
}
