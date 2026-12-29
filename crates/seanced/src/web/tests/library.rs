use std::time::Duration;

use askama_datastar::escaping::get;

use super::fixture::Service;
use crate::library::{AlbumMove, by_path, discogs_master, release_id};
use crate::web::routes::library::_plan::*;
use crate::web::routes::library::*;
use crate::web::state::library::action::*;
use crate::web::state::library::art::*;
use crate::web::state::library::change::*;
use crate::web::state::library::filter::*;

mod keep;
mod small;
mod typed;

#[test]
fn new_art_goes_where_the_form_ticks() {
    let form = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    assert_eq!(
        ArtChoice::from_form(&form(&[("art", "t"), ("embed", "1")])),
        Some(ArtChoice {
            token: "t".into(),
            embed: true,
            file: false,
        })
    );
    let both = ArtChoice::from_form(&form(&[("art", "t"), ("embed", "1"), ("file", "1")]));
    assert_eq!(both.map(|c| (c.embed, c.file)), Some((true, true)));
    assert_eq!(ArtChoice::from_form(&form(&[("embed", "1")])), None);
}

#[test]
fn only_the_latest_previewed_images_are_held() {
    let art = ArtStash::default();
    let image = || crate::art::Image {
        bytes: vec![0xFF, 0xD8, 0xFF],
        mime: "image/jpeg",
        width: 1,
        height: 1,
        resized: false,
    };
    let first = stash(&art, image());
    assert!(stashed(&art, &first).is_some());
    let rest: Vec<String> = (0..ART_HELD).map(|_| stash(&art, image())).collect();
    assert!(stashed(&art, &first).is_none());
    assert!(rest.iter().all(|t| stashed(&art, t).is_some()));
    assert!(stashed(&art, "made-up").is_none());
}

/// A path, artist, album title and format, and the album's tracks.
type Held<'a> = (&'a str, &'a str, &'a str, &'a str, Vec<sift::meta::Track>);

/// The sets of `held` listed as one album in more than one format.
fn in_formats(held: &[Held]) -> Vec<Vec<String>> {
    let copies: Vec<_> = held
        .iter()
        .map(
            |(path, artist, album, format, tracks)| crate::library::HeldCopy {
                path: path.to_string(),
                artist: artist.to_string(),
                album: album.to_string(),
                format: format.to_string(),
                tracks: tracks.iter().collect(),
            },
        )
        .collect();
    let mut found = crate::library::in_formats(&copies);
    for set in &mut found {
        set.sort();
    }
    found.sort();
    found
}

/// Tracks of one disc, each a title and a length in seconds.
fn disc(disc: Option<u32>, tracks: &[(&str, u64)]) -> Vec<sift::meta::Track> {
    let track = |&(title, length): &(&str, u64)| sift::meta::Track {
        title: Some(title.into()),
        disc,
        duration: Duration::from_secs(length),
        ..Default::default()
    };
    tracks.iter().map(track).collect()
}

#[test]
fn albums_held_in_more_than_one_format_are_grouped_across_editions() {
    let jaws = "Both Ways Open Jaws";
    let deluxe = "Both Ways Open Jaws (Deluxe Edition)";
    let live = "Both Ways Open Jaws Extended: Live Sessions";
    let one = |title, length| disc(None, &[(title, length)]);
    let found = in_formats(&[
        (
            "/a",
            "The Dø",
            jaws,
            "MP3",
            disc(None, &[("Dust It Off", 226), ("Gonna Be Sick!", 190)]),
        ),
        (
            "/b",
            "the dø",
            deluxe,
            "FLAC",
            disc(
                Some(1),
                &[
                    ("Dust It Off", 228),
                    ("Gonna be sick", 190),
                    ("Slippery Slope", 214),
                ],
            ),
        ),
        ("/c", "The Dø", live, "FLAC", one("Dust It Off", 226)),
        // The same format twice.
        ("/d", "Burial", "Untrue", "FLAC", one("Archangel", 238)),
        ("/e", "Burial", "Untrue", "FLAC", one("Archangel", 238)),
        // A series under one title.
        ("/f", "Anetha", "Mixes", "MP3", one("January", 3600)),
        ("/g", "Anetha", "Mixes", "Opus", one("February", 3600)),
    ]);
    assert_eq!(found, [["/a", "/b"]]);
}

#[test]
fn another_version_of_an_album_is_not_it_in_another_format() {
    let listed = |title| {
        let song = || disc(None, &[("Archangel", 238)]);
        let held = [
            ("/a", "Burial", "Untrue", "FLAC", song()),
            ("/b", "Burial", title, "MP3", song()),
        ];
        !in_formats(&held).is_empty()
    };
    for title in [
        "Untrue (Deluxe Edition)",
        "Untrue (Collector's Edition)",
        "Untrue [2011 Remaster]",
        "Untrue (25th Anniversary Edition) [Vinyl]",
    ] {
        assert!(listed(title), "{title}");
    }
    for title in [
        "Untrue (Instrumental Version)",
        "Untrue (1999)",
        "Untrue (1999 Edition)",
        "Untrue (Mono)",
        "Untrue (CD 2)",
        "Untrue (Live) [Deluxe Edition]",
    ] {
        assert!(!listed(title), "{title}");
    }
}

#[test]
fn different_music_is_not_one_album_in_two_formats() {
    let pair = |mp3, flac| {
        let held = [("/a", "A", "B", "MP3", mp3), ("/b", "A", "B", "FLAC", flac)];
        !in_formats(&held).is_empty()
    };
    let tracks = [("Track 1", 200), ("Track 2", 300)];
    let first = || disc(Some(1), &tracks);
    assert!(pair(first(), first()));
    assert!(pair(first(), disc(None, &tracks)), "no disc is the first");
    assert!(!pair(first(), disc(Some(2), &tracks)), "another disc");
    for (what, other) in [
        ("lengths", [("Track 1", 260), ("Track 2", 360)]),
        ("one length", [("Track 1", 200), ("Track 2", 304)]),
        ("one title", [("Track 1", 200), ("Bonus", 300)]),
        ("a version", [("Track 1", 200), ("Track 2 (Dub)", 300)]),
        ("unread lengths", [("Track 1", 0), ("Track 2", 0)]),
    ] {
        assert!(!pair(first(), disc(None, &other)), "{what}");
    }
    let one = |title, length| disc(None, &[(title, length)]);
    assert!(
        !pair(one("Track 1", 0), one("Track 1", 0)),
        "unread lengths"
    );
    for (a, b, same) in [
        ("", "", false),
        (" ", " ", false),
        ("?", "!", false),
        ("?", "?", true),
    ] {
        assert_eq!(pair(one(a, 200), one(b, 200)), same, "{a:?} and {b:?}");
    }
    // Two of one title are two tracks.
    let twice = disc(None, &[("Untitled", 200), ("Untitled", 201)]);
    let once = disc(None, &[("Untitled", 200), ("Other", 300)]);
    assert!(!pair(once, twice));
}

#[test]
fn recording_ids_say_what_is_one_album_in_two_formats() {
    let pair = |mp3: (&str, Option<&str>), flac: (&str, Option<&str>)| {
        let [mp3, flac] = [mp3, flac].map(|(title, id)| {
            let mut tracks = disc(None, &[(title, 200)]);
            tracks[0].mb_recording_id = id.map(String::from);
            tracks
        });
        let held = [("/a", "A", "B", "MP3", mp3), ("/b", "A", "B", "FLAC", flac)];
        !in_formats(&held).is_empty()
    };
    assert!(pair(("Song", Some("x")), ("Canción", Some("x"))));
    assert!(pair(("Song", Some("x")), ("Song", None)));
    assert!(!pair(("Song", Some("x")), ("Song", Some("y"))));
}

#[test]
fn discs_are_not_listed_together_through_an_album_that_has_both() {
    let (one, two) = ([("One", 200), ("Two", 210)], [("Three", 220)]);
    let both = || [disc(Some(1), &one), disc(Some(2), &two)].concat();
    let found = in_formats(&[
        ("/cd1", "A", "B", "FLAC", disc(Some(1), &one)),
        ("/cd2", "A", "B", "ALAC", disc(Some(2), &two)),
        ("/both", "A", "B", "MP3", both()),
    ]);
    assert_eq!(found, [["/both", "/cd1"]]);
}

#[test]
fn a_copy_in_another_format_is_found_beside_a_fuller_one_in_its_own() {
    let song = [("One", 200)];
    let (deluxe, japan) = ([song[0], ("Two", 210)], [song[0], ("Three", 220)]);
    let found = in_formats(&[
        ("/deluxe", "A", "B", "FLAC", disc(None, &deluxe)),
        ("/japan", "A", "B", "MP3", disc(None, &japan)),
        ("/album", "A", "B", "FLAC", disc(None, &song)),
    ]);
    assert_eq!(found, [["/album", "/japan"]]);
}

fn change(from: &str, to: Option<&str>) -> Change {
    Change::of(&AlbumMove {
        from: from.into(),
        to: to.map(Into::into),
        refused: to.is_none().then(|| "collides".into()),
        files: 1,
    })
}

#[test]
fn a_move_is_named_for_the_least_it_changes() {
    let from = "/m/Burial/(2007) Untrue [FLAC]";
    assert_eq!(change(from, Some(from)), Change::FileNames);
    assert_eq!(
        change(
            "/m/Burial/(2007) Untrue_ Remixes [FLAC]",
            Some("/m/Burial/(2007) Untrue- Remixes [FLAC]")
        ),
        Change::Spelling
    );
    assert_eq!(
        change(from, Some("/m/Burial/(2008) Untrue [FLAC]")),
        Change::Year
    );
    assert_eq!(
        change(
            "/m/Burial_/(2007) Untrue [FLAC]",
            Some("/m/Burial-/(2008) Untrue [FLAC]")
        ),
        Change::Year
    );
    assert_eq!(
        change(from, Some("/m/Kode9 & Burial/(2007) Untrue [FLAC]")),
        Change::Tags
    );
    assert_eq!(change(from, None), Change::Refused);
}

#[test]
fn only_four_digit_runs_count_as_years() {
    assert_eq!(without_years("(1999) 101 Hits 12345"), "(#) 101 Hits 12345");
    assert_ne!(
        without_years("/m/A/(2001) X"),
        without_years("/m/A/(2001) X 2")
    );
}

#[test]
fn paths_become_exact_alternatives() {
    assert_eq!(
        by_path(["/m/a", "/m/b"]),
        vec!["path:=/m/a", ",", "path:=/m/b"]
    );
    let q = sift::library::Query::parse(&by_path(["/m/a, b+", "/m/-c"])).unwrap();
    assert_eq!(q.sort.len(), 0);
}

fn filter(since: &str, from: &str) -> Filter {
    Filter {
        since: since.into(),
        from: from.into(),
        ..Default::default()
    }
}

#[test]
fn an_import_date_becomes_a_lower_bound() {
    // A Sunday afternoon.
    let now = chrono::DateTime::parse_from_rfc3339("2026-10-18T15:30:00Z")
        .unwrap()
        .to_utc();
    let midnight = now.date_naive().and_hms_opt(0, 0, 0).unwrap().and_utc();
    assert_eq!(
        filter("today", "").since_secs(now),
        Some(midnight.timestamp())
    );
    assert_eq!(
        filter("week", "").since_secs(now),
        Some(1_791_763_200),
        "Monday 12 October"
    );
    assert_eq!(
        filter("month", "").since_secs(now),
        Some(1_790_812_800),
        "1 October"
    );
    assert_eq!(
        filter("date", "2026-09-01").since_secs(now),
        Some(1_788_220_800)
    );
    assert_eq!(filter("date", "not a date").since_secs(now), None);
    assert_eq!(filter("", "").since_secs(now), None);
}

#[test]
fn the_list_is_newest_first_after_any_sort_asked_for() {
    let f = Filter {
        q: "artist:burial year-".into(),
        ..Default::default()
    };
    assert_eq!(
        f.terms(),
        ["artist:burial", "year-", "added-", "albumartist+", "album+"]
    );
    let q = sift::library::Query::parse(&f.terms()).unwrap();
    assert_eq!(q.sort[0], ("year".to_string(), false));
    assert_eq!(q.sort[1], ("added".to_string(), false));
}

#[test]
fn a_format_narrows_the_list_and_nothing_else_reaches_the_query() {
    let wav = Filter {
        format: "WAV".into(),
        ..Default::default()
    };
    assert!(wav.terms().contains(&"format:=WAV".to_string()));
    let other = Filter {
        format: "WAV year:2000".into(),
        ..Default::default()
    };
    assert!(!other.terms().iter().any(|t| t.starts_with("format:")));
}

#[test]
fn a_form_carries_the_filter_beside_its_other_fields() {
    let form: Vec<(String, String)> = [("path", "/a"), ("q", " burial "), ("path", "/b")]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
    let f = Filter::from_fields(&form);
    assert_eq!(f.q, "burial");
}

#[test]
fn a_slot_is_a_plain_name() {
    // It is spliced into selectors.
    let slot = slot_of("/m/A");
    assert!(slot.starts_with('a') && slot.chars().all(|c| c.is_ascii_alphanumeric()));
}

#[test]
fn lyrics_are_summarised_without_their_timestamps() {
    let l = Lyric::of(&sift::PlannedLyrics {
        path: "/m/a/01 x.flac".into(),
        synced: true,
        text: "[00:01.00] First line\n[00:02.00]\n[00:03.00][00:09.00] Second".into(),
    });
    assert_eq!((l.lines, l.first.as_str()), (2, "First line"));
    assert_eq!(l.file, "01 x.flac");
}

#[test]
fn a_release_is_its_id_or_a_link_to_it() {
    let id = "4c3e0b3c-2f8a-4a4b-9d6e-2a1f3b5c7d9e";
    assert_eq!(release_id(id).as_deref(), Some(id));
    assert_eq!(
        release_id(&format!("https://musicbrainz.org/release/{id}/")).as_deref(),
        Some(id)
    );
    assert_eq!(
        release_id(&format!(
            "https://musicbrainz.org/release/{}?tab=x",
            id.to_uppercase()
        ))
        .as_deref(),
        Some(id)
    );
    assert_eq!(
        release_id(&format!("https://musicbrainz.org/release/{id}/cover-art")).as_deref(),
        Some(id)
    );
    assert_eq!(
        release_id(&format!("https://musicbrainz.org/release-group/{id}")),
        None
    );
    assert_eq!(
        release_id(&format!("https://musicbrainz.org/recording/{id}")),
        None
    );
    assert_eq!(release_id("monster"), None);
}

#[test]
fn a_discogs_release_is_its_id_or_a_link_to_it() {
    let ok = Some("discogs:123");
    assert_eq!(release_id(" discogs:123 ").as_deref(), ok);
    assert_eq!(
        release_id("https://www.discogs.com/release/123-Artist-Album").as_deref(),
        ok
    );
    assert_eq!(
        release_id("https://www.discogs.com/fr/release/123-Artist-Album?ev=rr").as_deref(),
        ok
    );
    assert_eq!(release_id("discogs.com/release/123").as_deref(), ok);
    assert_eq!(
        release_id("https://www.discogs.com/Artist-Album/release/123").as_deref(),
        ok
    );
    assert_eq!(
        release_id("https://www.discogs.com/master/123-Artist-Album"),
        None
    );
    assert_eq!(
        discogs_master("https://www.discogs.com/master/123-Artist-Album"),
        Some(123)
    );
    assert_eq!(
        discogs_master("https://www.discogs.com/fr/master/123"),
        Some(123)
    );
    assert_eq!(discogs_master("https://www.discogs.com/release/123"), None);
    assert_eq!(discogs_master("https://example.com/master/123"), None);
    assert_eq!(release_id("discogs:12a"), None);
    assert_eq!(release_id("discogs:"), None);
    assert_eq!(release_id("https://musicbrainz.org/release/123"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_opens_an_album_is_no_submit_until_it_is_pressed() {
    let service = Service::start().await;
    let library = &service.app.library;
    small::album(&library.root().join("Burial/Untrue"));
    library.rescan().await.unwrap();
    let router = service.router();
    let (_, page) = get(&router, "/library", false, Duration::from_secs(5)).await;
    let (_, rows) = page.split_once("id=\"lib-rows\"").unwrap();
    let (rows, _) = rows.split_once("</ul>").unwrap();
    assert!(rows.contains("form=\"lib-open\""), "{rows}");
    assert!(!rows.contains("type=\"submit\""), "{rows}");
}
