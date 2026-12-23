use slsk_engine::slsk_proto::RawStr;
use slsk_engine::slsk_proto::peer::{Directory, FileEntry};

use crate::web::Draw as _;
use crate::web::page::browse::downloads::*;
use crate::web::page::browse::place::*;
use crate::web::page::browse::tree::*;
use crate::web::page::browse::*;

fn dir(name: &str, files: usize) -> Directory {
    Directory {
        name: RawStr::from(name.to_string()),
        files: (0..files)
            .map(|i| FileEntry {
                name: RawStr::from(format!("{i}.flac")),
                size: 1,
                extension: "flac".into(),
                attrs: Vec::new(),
            })
            .collect(),
    }
}

#[test]
fn a_level_lists_folders_below_it_including_unlisted_ones() {
    let dirs = vec![
        dir("@@music\\A\\One", 2),
        dir("@@music\\A\\Two", 3),
        dir("@@music\\B", 1),
        dir("@@other\\C\\D", 4),
    ];
    let (top, here) = level(&dirs, b"");
    assert!(here.is_none());
    assert_eq!(
        top.iter()
            .map(|c| (c.name.as_str(), c.files))
            .collect::<Vec<_>>(),
        vec![("@@music", 6), ("@@other", 4)]
    );
    let (music, _) = level(&dirs, b"@@music");
    assert_eq!(
        music.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        vec!["A", "B"]
    );
    let (below_b, here) = level(&dirs, b"@@music\\B");
    assert!(below_b.is_empty());
    assert_eq!(here.map(|d| d.files.len()), Some(1));
    // A sibling whose name starts the same is not beneath it.
    let (a, _) = level(
        &[dir("@@music\\A", 1), dir("@@music\\AB\\x", 1)],
        b"@@music\\A",
    );
    assert!(a.is_empty());
}

#[test]
fn a_tree_downloads_as_albums_with_discs_kept_together() {
    let dirs = vec![
        dir("@@music\\A\\One", 2),
        dir("@@music\\A\\Two\\CD1", 3),
        dir("@@music\\A\\Two\\CD2", 3),
        dir("@@music\\AB", 1),
    ];
    let a = albums(&dirs, b"@@music\\A");
    assert_eq!(
        a.iter()
            .map(|(k, v)| (String::from_utf8_lossy(k).into_owned(), v.len()))
            .collect::<Vec<_>>(),
        vec![
            ("@@music\\A\\One".to_string(), 2),
            ("@@music\\A\\Two".to_string(), 6)
        ]
    );
    let two = &a[b"@@music\\A\\Two".as_slice()];
    assert_eq!(two[0].2, "CD1");
    assert_eq!(two[5].2, "CD2");
    // A disc folder opened directly is its own album.
    let cd = albums(&dirs, b"@@music\\A\\Two\\CD1");
    assert_eq!(cd.len(), 1);
    assert_eq!(cd.values().next().unwrap()[0].2, "");
    assert_eq!(albums(&dirs, b"").len(), 3);
}

fn scans(name: &str) -> Directory {
    Directory {
        name: RawStr::from(name.to_string()),
        files: ["front.jpg", "back.jpg"]
            .iter()
            .map(|f| FileEntry {
                name: RawStr::from(f.to_string()),
                size: 1,
                extension: "jpg".into(),
                attrs: Vec::new(),
            })
            .collect(),
    }
}

#[test]
fn folders_without_music_go_with_the_album_above_them() {
    let root = "music\\Recoil (FLAC)\\Albums";
    let dirs = vec![
        dir(&format!("{root}\\2000 Liquid (CD)"), 2),
        scans(&format!("{root}\\2000 Liquid (CD)\\Covers")),
        scans(&format!("{root}\\2000 Liquid (CD)\\CD-Extra\\Assets")),
        dir(&format!("{root}\\2007 subHuman (CD)\\CD1"), 3),
        scans(&format!("{root}\\2007 subHuman (CD)\\CD1\\Scans")),
        scans(&format!("{root}\\2007 subHuman (CD)\\PICTURES")),
        // Nothing above it holds music.
        scans("music\\Recoil (FLAC)\\Xtras"),
    ];
    let a = albums(&dirs, b"music");
    let summary: Vec<(String, Vec<String>)> = a
        .iter()
        .map(|(k, v)| {
            let mut subs: Vec<String> = v.iter().map(|f| f.2.clone()).collect();
            subs.dedup();
            (String::from_utf8_lossy(k).into_owned(), subs)
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                format!("{root}\\2000 Liquid (CD)"),
                vec!["".into(), "Covers".into(), "CD-Extra/Assets".into()]
            ),
            (
                format!("{root}\\2007 subHuman (CD)"),
                vec!["CD1".into(), "CD1/Scans".into(), "PICTURES".into()]
            ),
        ]
    );
    // A scans folder opened on its own is no album.
    assert!(
        albums(
            &dirs,
            format!("{root}\\2000 Liquid (CD)\\Covers").as_bytes()
        )
        .is_empty()
    );
}

fn place(at: &str, open: &[&str]) -> Place {
    Place {
        username: "u".into(),
        at: at.as_bytes().to_vec(),
        open: open.iter().map(|o| o.as_bytes().to_vec()).collect(),
        filter: String::new(),
        shown: ROWS,
        found: ROWS,
    }
}

#[test]
fn a_filter_finds_the_shallowest_folder_or_the_file_holding_every_word() {
    let dirs = vec![
        dir("@@music\\Aphex Twin\\Drukqs\\CD1", 2),
        dir("@@music\\Aphex Twin\\Drukqs\\CD2", 2),
        dir("@@music\\Aphex Twin\\Selected", 3),
        dir("@@music\\Autechre", 4),
    ];
    let names = |p: &Place| {
        let (hits, total) = found(p, &dirs);
        let names: Vec<String> = hits
            .iter()
            .map(|h| match h {
                Hit::Folder(f) => format!("dir {}", f.name),
                Hit::File(f) => format!("file {}", f.name),
            })
            .collect();
        (names, total)
    };
    let mut p = place("@@music", &[]);
    p.filter = "aphex DRUKQS".into();
    assert_eq!(names(&p), (vec!["dir Aphex Twin / Drukqs".into()], 1));
    p.filter = "autechre 3.flac".into();
    assert_eq!(names(&p), (vec!["file 3.flac".into()], 1));
    // The open folder's own name is not matched, only what is under it.
    p.filter = "music".into();
    assert_eq!(names(&p).1, 0);
    // Going to a folder drops the filter.
    assert!(reread(&p.go(b"@@music\\Autechre")).filter.is_empty());
    assert_eq!(reread(&p.address()).filter, "music");
}

/// The address as a request for it reads.
fn query(at: &Browse) -> Browse {
    let at = at.to_string().parse().unwrap();
    let axum_extra::extract::Query(at) = axum_extra::extract::Query::try_from_uri(&at).unwrap();
    at
}

fn reread(at: &Browse) -> Place {
    Place::of(&query(at))
}

#[test]
fn the_address_names_expanded_folders_relative_to_the_open_one() {
    let p = place("@@music\\A", &["@@music\\A\\One", "@@music\\A\\One\\CD1"]);
    let q = query(&p.address());
    assert_eq!(q.open, vec!["One", "One/CD1"]);
    assert_eq!(Place::of(&q), p);
}

#[test]
fn a_name_the_address_cannot_spell_goes_as_its_bytes() {
    let mut p = place("@@m", &["@@m\\a/b"]);
    p.open.insert(b"@@m\\Bj\xf6rk".to_vec());
    let q = query(&p.address());
    assert!(q.open.iter().all(|o| o.starts_with(RAW)));
    assert_eq!(Place::of(&q), p);
}

#[test]
fn collapsing_a_folder_forgets_what_was_open_under_it() {
    let p = place("", &["A", "A\\B", "AB"]);
    let q = reread(&p.toggle(b"A"));
    assert_eq!(q, place("", &["AB"]));
    let q = reread(&p.toggle(b"C"));
    assert!(q.open.contains(b"C".as_slice()));
}

#[test]
fn moving_keeps_what_is_open_below_and_the_way_back_down() {
    let p = place("A\\B", &["A\\B\\C", "A\\B\\C\\D"]);
    // Down: what was open below the new folder stays open.
    let down = reread(&p.go(b"A\\B\\C"));
    assert_eq!(down, place("A\\B\\C", &["A\\B\\C\\D"]));
    // Up: the folder left, and everything open in it, stays expanded.
    let up = reread(&p.go(b""));
    assert_eq!(up, place("", &["A", "A\\B", "A\\B\\C", "A\\B\\C\\D"]));
    // Sideways: nothing open elsewhere follows.
    let side = reread(&p.go(b"X"));
    assert_eq!(side, place("X", &[]));
}

/// The page at `p`, and how often each of `what` is in it.
fn drawn<const N: usize>(p: &Place, dirs: &[Directory], what: [&str; N]) -> [usize; N] {
    let html = Shares::tree(p, dirs, None, false, false).draw();
    what.map(|what| html.matches(what).count())
}

const FOLDER: &str = "aria-expanded=";
const TICK: &str = "type=\"checkbox\"";

#[test]
fn a_long_folder_is_drawn_as_far_as_it_is_scrolled() {
    let dirs: Vec<Directory> = (0..300)
        .map(|i| dir(&format!("@@m\\{i:05}"), 1))
        .chain([dir("@@m", 300)])
        .collect();
    let drawn = |p: &Place| drawn(p, &dirs, [FOLDER, TICK, "Download ticked", "Show more"]);
    let mut p = place("@@m", &[]);
    // Its files are after its folders, and there is none to tick yet.
    assert_eq!(drawn(&p), [200, 0, 0, 1]);
    p = reread(&p.more());
    assert_eq!(drawn(&p), [300, 100, 1, 1]);
    p = reread(&p.more());
    assert_eq!(drawn(&p), [300, 300, 1, 0]);
}

#[test]
fn a_filter_grows_by_itself_and_gives_the_tree_back_as_long_as_it_was() {
    let dirs = [dir("@@m", 700)];
    let more = |p: &Place| drawn(p, &dirs, ["Show more"]) == [1];
    let mut p = place("@@m", &[]);
    p.shown = 600;
    p.filter = "flac".into();
    let (hits, total) = found(&p, &dirs);
    assert_eq!((hits.len(), total, more(&p)), (ROWS, 700, true));
    p = reread(&p.more());
    assert_eq!((p.shown, p.found), (600, 2 * ROWS));
    p.found = 700;
    assert!(!more(&p));
    // The form that narrows it names the tree's length, and not its own.
    let html = Shares::tree(&p, &dirs, None, false, false).draw();
    assert!(html.contains("value=\"600\" name=\"shown\""), "{html}");
    assert!(!html.contains("name=\"found\""));
}

#[test]
fn a_folder_opened_in_place_has_its_first_rows_and_a_link_to_the_rest() {
    let dirs = [
        dir("@@m\\A", 300),
        dir("@@m\\A\\in it", 1),
        dir("@@m\\B", ROWS),
        dir("@@m", 300),
    ];
    let drawn = |p: &Place| {
        let what = [FOLDER, TICK, ".flac<", "Show more", "Show all 301"];
        drawn(p, &dirs, what)
    };
    let p = place("@@m", &[]);
    assert_eq!(drawn(&p), [2, 198, 198, 1, 0]);
    // It takes no row off the page, nor grows with the folder it is in.
    let mut p = reread(&p.toggle(b"@@m\\A"));
    assert_eq!(drawn(&p), [3, 198, 198 + 199, 1, 1]);
    p = reread(&p.more());
    assert_eq!(drawn(&p), [3, 300, 300 + 199, 0, 1]);
    // One that is drawn whole has no link.
    p = reread(&p.toggle(b"@@m\\B"));
    assert_eq!(drawn(&p), [3, 300, 300 + 199 + ROWS, 0, 1]);
    assert_eq!(reread(&p.go(b"@@m\\A")).shown, ROWS);
}

#[test]
fn crumbs_lead_back_up() {
    let c = crumbs(b"@@music\\A\\One");
    assert_eq!(
        c.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        vec!["@@music", "A", "One"]
    );
    assert_eq!(c[1].path, b"@@music\\A");
}
