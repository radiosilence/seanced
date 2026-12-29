//! Binning an album while another copy of it stays.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use askama_datastar::escaping::{get, send};
use axum::body::Body;
use axum::http::Request;

use crate::web::UiState;
use crate::web::routes::library::copies_key;
use crate::web::state::library::action::Action;
use crate::web::state::library::key;
use crate::web::state::library::runs::{Ended, queue, resume};
use crate::web::tests::fixture::Service;

/// Two copies of an album: the one sift would keep, then its spare.
async fn copies(service: &Service) -> [String; 2] {
    use lofty::tag::{Accessor, Tag, TagExt, TagType};
    let library = &service.app.library;
    for dir in ["Untrue", "Untrue again"] {
        let dir = library.root().join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("01.wav");
        crate::flac::tests::wav(&track, 16, 2, 20_000);
        let mut tag = Tag::new(TagType::Id3v2);
        tag.set_artist("Burial".into());
        tag.set_album("Untrue".into());
        tag.set_title("Archangel".into());
        tag.save_to_path(&track, lofty::config::WriteOptions::default())
            .unwrap();
    }
    library.rescan().await.unwrap();
    let set = library.duplicates(&[], false).await.unwrap().remove(0);
    [set.keep.path, set.spares[0].album.path.clone()]
}

/// Bins `path` while `kept` stays, after whatever was queued before it.
async fn bin(s: &UiState, action: Action, path: &str, kept: &str) -> Ended {
    let with = HashMap::from([(key(path), kept.to_string())]);
    let ended = queue(s, action, vec![path.to_string()], with, String::new());
    ended.await.unwrap().await.unwrap()
}

fn held(path: &str) -> bool {
    Path::new(path).exists()
}

#[tokio::test(flavor = "multi_thread")]
async fn keeping_each_copy_in_turn_leaves_the_first_kept() {
    let service = Service::start().await;
    let [one, other] = copies(&service).await;
    let s = UiState::new(service.app.clone());
    let router = crate::web::routed(s.clone());
    let wait = Duration::from_secs(5);
    let set = copies_key([one.as_str(), other.as_str()]);
    let keep = Request::post(format!("/library/keep/dups/{set}/{}", key(&other)))
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .unwrap();
    send(&router, keep, wait).await;
    // The list offers the other until that has run.
    let ended = bin(&s, Action::Keep, &other, &one).await;
    assert!(!ended.ok, "{}", ended.words);
    assert!(held(&other) && !held(&one));
    let (_, page) = get(&router, "/library", false, wait).await;
    let kept = Path::new(&one).file_name().unwrap().to_string_lossy();
    let why = format!("the copy to keep, {kept}, is no longer in the library");
    assert!(page.contains(&why), "{page}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_that_is_not_the_spare_is_not_binned_as_one() {
    let service = Service::start().await;
    let [kept, spare] = copies(&service).await;
    let s = UiState::new(service.app.clone());
    assert!(!bin(&s, Action::Bin, &kept, &spare).await.ok);
    assert!(held(&kept) && held(&spare));
    let ended = bin(&s, Action::Bin, &spare, &kept).await;
    assert!(ended.ok, "{}", ended.words);
    assert!(held(&kept) && !held(&spare));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_bin_that_does_not_say_whether_a_copy_stays_is_left() {
    let service = Service::start().await;
    let [saved, chosen] = copies(&service).await;
    let paths = [saved.clone()];
    crate::db::queue_library_action(&service.app.db, "bin", &paths, &HashMap::new(), "")
        .await
        .unwrap();
    let s = UiState::new(service.app.clone());
    resume(&s);
    let ended = bin(&s, Action::Bin, &chosen, "").await;
    assert!(ended.ok, "{}", ended.words);
    assert!(held(&saved) && !held(&chosen));
}
