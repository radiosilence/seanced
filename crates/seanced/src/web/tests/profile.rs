use slsk_engine::slsk_proto::peer::UserInfo;
use slsk_engine::slsk_proto::server::{UserStats, UserStatus};

use crate::web::Draw;
use crate::web::routes::profile::_parts;
use crate::web::state::peers::Server;

/// A peer's profile, as its card draws it.
fn peer(
    username: &str,
    banned: bool,
    server: &Server,
    info: Option<&UserInfo>,
    note: Option<String>,
    asking: bool,
) -> String {
    _parts::peer(username, banned, server, info, note, asking)
        .draw()
        .to_string()
}

fn info(picture: Option<&'static [u8]>) -> UserInfo {
    UserInfo {
        description: "<b>dub</b> techno".into(),
        picture: picture.map(bytes::Bytes::from_static),
        total_uploads: 42,
        queue_size: 3,
        slots_free: true,
        upload_permitted: None,
    }
}

#[test]
fn a_peers_profile_shows_what_they_and_the_server_said() {
    let server = Server {
        status: Some(UserStatus::Away),
        stats: Some(UserStats {
            avg_speed: 2048,
            upload_num: 7,
            files: 1000,
            dirs: 90,
        }),
        interests: Some((vec!["dub".into()], vec!["noise".into()])),
    };
    let html = peer(
        "ann",
        false,
        &server,
        Some(&info(Some(b"\x89PNG\r\n\x1a\nxx"))),
        None,
        false,
    );
    assert!(html.contains("&#60;b&#62;dub&#60;/b&#62; techno"), "{html}");
    assert!(
        html.contains("/profile/picture?username=ann&#38;v="),
        "{html}"
    );
    assert!(html.contains("1000 files in 90 folders"));
    assert!(html.contains("2.0 KB/s"));
    assert!(html.contains(">42<"));
    assert!(
        html.contains(r#"<span class="status warn">away</span>"#),
        "{html}"
    );
    assert!(html.contains("noise"));
    assert!(html.contains("/browse?username=ann"));
}

#[test]
fn a_picture_that_is_not_an_image_is_not_shown() {
    let html = peer(
        "ann",
        false,
        &Server::default(),
        Some(&info(Some(b"<svg/>"))),
        None,
        false,
    );
    assert!(!html.contains("/profile/picture"), "{html}");
}

#[test]
fn without_the_peer_the_servers_part_still_shows() {
    let server = Server {
        stats: Some(UserStats {
            upload_num: 7,
            ..Default::default()
        }),
        ..Default::default()
    };
    let html = peer(
        "ann",
        false,
        &server,
        None,
        Some("ann did not send their profile".into()),
        false,
    );
    assert!(html.contains("did not send their profile"));
    assert!(html.contains(">7<"));
    assert!(!html.contains("No description."));
}
