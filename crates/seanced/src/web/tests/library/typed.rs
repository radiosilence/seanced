//! What typing into the edit forms changes.

use crate::web::page::library::plan::typed::*;

fn track(path: &str, title: &str, album: &str, genre: Option<&str>) -> sift::meta::Track {
    sift::meta::Track {
        path: path.into(),
        title: Some(title.into()),
        album: Some(album.into()),
        genre: genre.map(Into::into),
        ..Default::default()
    }
}

fn form(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn an_edit_is_only_what_was_typed_differently() {
    let tracks = [
        track("/m/a/1.flac", "One", "Monstre", Some("Rock")),
        track("/m/a/2.flac", "Two", "Monstre", None),
    ];
    let edits = edits_from(
        &tracks,
        &form(&[
            ("a-album", "Monster"),
            // Differs between the files and left blank: untouched.
            ("a-genre", ""),
            ("a-label", ""),
            ("t0-file", "/m/a/1.flac"),
            ("t0-title", "One"),
            ("t1-file", "/m/a/2.flac"),
            ("t1-title", "Two (Live)"),
        ]),
    )
    .unwrap();
    assert_eq!(
        edits.album,
        [("album".to_string(), Some("Monster".to_string()))]
    );
    assert_eq!(
        edits.tracks,
        [(
            std::path::PathBuf::from("/m/a/2.flac"),
            vec![("title".to_string(), Some("Two (Live)".to_string()))]
        )]
    );
    let cleared = edits_from(&tracks, &form(&[("a-album", "")])).unwrap();
    assert_eq!(cleared.album, [("album".to_string(), None)]);

    let mut credited = tracks[0].clone();
    credited.artist = Some("A × B".into());
    credited.artists = vec!["A".into(), "B".into()];
    let renamed = edits_from(
        &[credited],
        &form(&[
            ("t0-file", "/m/a/1.flac"),
            ("t0-artist", "A & B"),
            ("t0-title", " One "),
        ]),
    )
    .unwrap();
    assert_eq!(
        renamed.tracks[0].1,
        [
            ("artist".to_string(), Some("A & B".to_string())),
            ("artists".to_string(), None)
        ],
        "the list of artists goes with the credit; a title typed with spaces is the same title"
    );
}

#[test]
fn an_edit_across_albums_sets_what_was_typed_and_clears_what_was_ticked() {
    let tracks = [
        sift::meta::Track {
            album_artist: Some("A × B".into()),
            album_artists: vec!["A".into(), "B".into()],
            label: Some("Warp".into()),
            ..track("/m/a/1.flac", "One", "Monstre", Some("Rock"))
        },
        track("/m/a/2.flac", "Two", "Monstre", None),
    ];
    let edits = batch_edits_from(
        &tracks,
        &form(&[
            ("a-albumartist", " A & B "),
            ("a-genre", "Rock"),
            ("a-date", ""),
            ("a-label", ""),
            ("clear-label", "1"),
            ("clear-catalognum", "1"),
        ]),
    )
    .unwrap();
    assert_eq!(
        edits.album,
        [
            ("albumartist".to_string(), Some("A & B".to_string())),
            ("genre".to_string(), Some("Rock".to_string())),
            ("label".to_string(), None),
        ],
        "a genre one file lacks is set; a blank date is left; a catalogue number no file has needs no clearing"
    );
    assert_eq!(
        edits.tracks,
        [(
            std::path::PathBuf::from("/m/a/1.flac"),
            vec![("albumartists".to_string(), None)]
        )],
        "the list of album artists goes with the retyped album artist"
    );

    let same = batch_edits_from(&tracks, &form(&[("a-album", "Other"), ("a-genre", "")]));
    assert!(
        same.is_err(),
        "the album title is not offered, so nothing was asked"
    );
    assert!(
        batch_edits_from(
            &tracks,
            &form(&[("a-label", "Ninja"), ("clear-label", "1")])
        )
        .is_err()
    );
    let agreed = sift::meta::Track {
        genre: Some("Rock".into()),
        ..tracks[1].clone()
    };
    assert!(
        batch_edits_from(&[agreed], &form(&[("a-genre", "Rock")]))
            .unwrap()
            .is_empty(),
        "a value every file has already is no edit"
    );
}

#[test]
fn a_release_type_is_a_primary_type_and_its_secondary_types() {
    let typed = |types: Option<&str>, pairs: &[(&str, &str)]| {
        let t = sift::meta::Track {
            release_types: types
                .map(|t| t.split("; ").map(Into::into).collect())
                .unwrap_or_default(),
            ..track("/m/a/1.flac", "One", "Monstre", None)
        };
        edits_from(&[t], &form(pairs)).unwrap().album
    };
    let set = |v: &str| vec![("albumtypes".to_string(), Some(v.to_string()))];
    assert_eq!(
        typed(
            None,
            &[
                ("type-primary", "album"),
                ("type-secondary", "dj-mix"),
                ("type-secondary", "compilation"),
            ]
        ),
        set("album; compilation; dj-mix"),
        "secondary types follow the primary in MusicBrainz's order"
    );
    assert!(
        typed(
            Some("compilation; album"),
            &[("type-primary", "album"), ("type-secondary", "compilation")]
        )
        .is_empty(),
        "the same types in another order are no change"
    );
    assert_eq!(
        typed(Some("ep; remix"), &[("type-primary", "none")]),
        [("albumtypes".to_string(), None)],
        "none chosen clears the type"
    );
    assert!(
        typed(Some("ep"), &[]).is_empty(),
        "a form without the type controls leaves it alone"
    );

    let tracks = [
        sift::meta::Track {
            release_types: vec!["ep".into()],
            ..track("/m/a/1.flac", "One", "Monstre", None)
        },
        sift::meta::Track {
            release_types: vec!["ep".into(), "remix".into()],
            ..track("/m/a/2.flac", "Two", "Monstre", None)
        },
    ];
    let batch = |pairs: &[(&str, &str)]| batch_edits_from(&tracks, &form(pairs));
    assert!(
        batch(&[("type-primary", "keep")]).is_err(),
        "the type left as is asks nothing"
    );
    assert_eq!(
        batch(&[("type-primary", "keep"), ("type-secondary", "live")])
            .unwrap()
            .album,
        set("ep; live"),
        "secondary types chosen alone go beside the album's own primary type"
    );
    assert_eq!(
        batch(&[("type-primary", "album"), ("clear-albumtypes", "1")])
            .unwrap()
            .album,
        [("albumtypes".to_string(), None)],
        "Clear wins over a type chosen"
    );
}

#[test]
fn a_release_type_is_not_lost_to_the_form() {
    let typed = |types: &[&str]| sift::meta::Track {
        release_types: types.iter().map(|t| t.to_string()).collect(),
        ..track("/m/a/1.flac", "One", "Monstre", None)
    };
    // The form as drawn for "album; ep": the second primary type is a
    // toggle, on.
    assert!(
        edits_from(
            &[typed(&["album", "ep"])],
            &form(&[("type-primary", "album"), ("type-secondary", "ep")])
        )
        .unwrap()
        .is_empty(),
        "a second primary type is offered, so saving the form keeps it"
    );
    let differ = [
        typed(&["album"]),
        sift::meta::Track {
            path: "/m/a/2.flac".into(),
            ..typed(&["ep"])
        },
    ];
    let keep_live = form(&[("type-primary", "keep"), ("type-secondary", "live")]);
    assert!(
        edits_from(&differ, &keep_live).is_err(),
        "one file's primary type is not given to the rest"
    );
    assert!(batch_edits_from(&differ, &keep_live).is_err());
    let untyped = [
        typed(&[]),
        sift::meta::Track {
            path: "/m/a/2.flac".into(),
            ..typed(&["ep"])
        },
    ];
    assert_eq!(
        batch_edits_from(&untyped, &keep_live).unwrap().album,
        [("albumtypes".to_string(), Some("ep; live".to_string()))],
        "a file with no type takes the others' primary type"
    );
    assert_eq!(
        batch_edits_from(
            &differ,
            &form(&[
                ("type-primary", "keep"),
                ("type-secondary", "live"),
                ("clear-albumtypes", "1")
            ])
        )
        .unwrap()
        .album,
        [("albumtypes".to_string(), None)],
        "Clear wins over the type's other controls"
    );
    assert!(
        edits_from(&differ, &form(&[("type-primary", "keep")]))
            .unwrap()
            .is_empty(),
        "kept, the type is left alone"
    );
    let reordered = [
        typed(&["album", "live"]),
        sift::meta::Track {
            path: "/m/a/2.flac".into(),
            ..typed(&["Live", "Album"])
        },
    ];
    assert!(
        edits_from(
            &reordered,
            &form(&[("type-primary", "album"), ("type-secondary", "live")])
        )
        .unwrap()
        .album
        .is_empty(),
        "the same types in another order and case are one type"
    );
}

#[test]
fn an_artist_is_renamed_only_where_named_exactly() {
    let t = |path: &str, artist: &str, album_artist: &str| sift::meta::Track {
        artist: Some(artist.into()),
        album_artist: Some(album_artist.into()),
        ..track(path, "One", "Monstre", None)
    };
    let tracks = [
        t("/m/a/1.flac", "Jay Z", "Jay Z"),
        t("/m/a/2.flac", "Jay Z & Kanye West", "Jay Z"),
        t("/m/a/3.flac", "Kanye West", "Jay Z"),
    ];
    let edits = batch_edits_from(
        &tracks,
        &form(&[("rename-from", " Jay Z "), ("rename-to", "JAY-Z")]),
    )
    .unwrap();
    let set = |f: &str| (f.to_string(), Some("JAY-Z".to_string()));
    assert_eq!(
        edits.tracks,
        [
            (
                "/m/a/1.flac".into(),
                vec![set("artist"), set("albumartist")]
            ),
            ("/m/a/2.flac".into(), vec![set("albumartist")]),
            ("/m/a/3.flac".into(), vec![set("albumartist")]),
        ],
        "a collaboration naming the artist is left alone"
    );
    assert_eq!(
        batch_edits_from(
            &tracks,
            &form(&[("rename-from", "jay z"), ("rename-to", "JAY-Z")])
        )
        .unwrap()
        .tracks
        .len(),
        3,
        "the name is found in any case"
    );
    assert!(
        batch_edits_from(
            &tracks,
            &form(&[("rename-from", "Jay Z"), ("rename-to", "Jay Z")])
        )
        .unwrap()
        .is_empty(),
        "renamed to itself, nothing changes"
    );
    let credited = sift::meta::Track {
        artists: vec!["Jay Z".into()],
        ..t("/m/a/1.flac", "Jay Z", "Someone")
    };
    assert_eq!(
        batch_edits_from(
            &[credited],
            &form(&[("rename-from", "Jay Z"), ("rename-to", "JAY-Z")])
        )
        .unwrap()
        .tracks[0]
            .1,
        [set("artist"), set("artists")],
        "the credit is renamed rather than cleared, so its MusicBrainz id stays"
    );
    assert!(batch_edits_from(&tracks, &form(&[("rename-from", "Jay Z")])).is_err());
    assert!(batch_edits_from(&tracks, &form(&[("rename-to", "JAY-Z")])).is_err());
    assert!(
        batch_edits_from(
            &tracks,
            &form(&[("rename-from", "  "), ("rename-to", "Foo")])
        )
        .is_err(),
        "a blank old name is no name"
    );
    assert!(
        batch_edits_from(
            &tracks,
            &form(&[
                ("rename-from", "Jay Z"),
                ("rename-to", "JAY-Z"),
                ("a-albumartist", "Someone")
            ])
        )
        .is_err()
    );
}

#[test]
fn a_number_typed_as_letters_is_refused() {
    let tracks = [sift::meta::Track {
        track: Some(1),
        ..track("/m/a/1.flac", "One", "Monstre", None)
    }];
    let typed = |n: &str| {
        edits_from(
            &tracks,
            &form(&[("t0-file", "/m/a/1.flac"), ("t0-track", n)]),
        )
    };
    assert!(typed("A1").is_err());
    assert!(typed("1/2").is_err());
    assert_eq!(
        typed("2").unwrap().tracks[0].1,
        [("track".to_string(), Some("2".to_string()))]
    );
    assert_eq!(
        typed("").unwrap().tracks[0].1,
        [("track".to_string(), None)],
        "a number left blank is cleared"
    );
}
