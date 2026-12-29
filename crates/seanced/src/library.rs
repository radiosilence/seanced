//! The library as a whole, through sift's index: listing it, re-filing it
//! under the current path rules, and moving spare copies of albums to a bin
//! beside it.
//!
//! The bin is outside the library directory, so neither Navidrome nor the
//! shares see what is in it, and on the same drive, so binning is a rename.
//! Nothing here deletes a file.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_graphql::SimpleObject;
use sift::library::{Album, Query, Value};
use sift::manage::{self, Plan};
use tokio::sync::Mutex;

use crate::art::{self, AlbumArt, ArtRemoved, ArtSet, CoverFile, FileArt, Image, Picture, Target};
use crate::live::{self, Topic};

pub struct Library {
    /// Answer queries, from the index as last refreshed. Connections of
    /// their own, so a read is never queued behind a scan (under SQLite's
    /// WAL each sees the last committed state while the writer works), and
    /// several, so a slow read does not hold up the others.
    readers: Vec<Mutex<sift::library::Library>>,
    /// The reader to wait on when all are busy.
    next_reader: AtomicU64,
    /// Scans the files, and makes every change to them.
    writer: Mutex<sift::library::Library>,
    /// The writes in tasks of their own; see [`Library::detached`].
    writes: tokio_util::task::TaskTracker,
    /// Wakes the refresh loop.
    stale: tokio::sync::Notify,
    /// The folders it is to read again: the root for the whole library.
    stale_dirs: parking_lot::Mutex<BTreeSet<PathBuf>>,
    /// Bumped whenever the index changes: by a refresh that found changes,
    /// or a change made through the writer.
    generation: AtomicU64,
    /// The whole library's duplicates and re-file plan, and the generation
    /// they were worked out at. Planning every track's destination takes
    /// seconds on a large library, and the answer changes only when the
    /// library does.
    overview: Mutex<Option<(u64, Arc<Overview>)>>,
    /// The last overview worked out, for a page that would rather show it
    /// than wait seconds while the next is worked out.
    last_overview: parking_lot::Mutex<Option<Arc<Overview>>>,
    overviews: AtomicU64,
    /// How many [`Quiet`]s are held.
    quiet: AtomicU64,
    /// Every album, and the generation it was read at. Reading and grouping
    /// every track takes about half a second on a few thousand albums, so
    /// listings filter and sort this in memory instead.
    all: Mutex<Option<(u64, Arc<Vec<Album>>)>>,
    /// When this service last put a cover image in the folder at each path,
    /// in seconds since the epoch: the index knows of the music alone. Kept
    /// in a file beside it, or a browser would be sent back to the picture
    /// it had before.
    covered: parking_lot::Mutex<HashMap<String, i64>>,
    covered_file: PathBuf,
    cfg: sift::Config,
    bin: PathBuf,
    tagger: std::sync::Arc<sift::Importer>,
    /// Fetches album art from a URL.
    http: reqwest::Client,
}

/// See [`Library::quiet`].
pub(crate) struct Quiet<'a>(&'a Library);

impl Drop for Quiet<'_> {
    fn drop(&mut self) {
        self.0.quiet.fetch_sub(1, Ordering::SeqCst);
        self.0.tell();
    }
}

#[derive(SimpleObject, Clone, Hash)]
pub struct LibraryAlbum {
    pub path: String,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<String>,
    pub format: String,
    pub tracks: usize,
    /// When the album's first file was indexed, in seconds since the epoch.
    pub added: Option<i64>,
    /// When a file of it was last written, in seconds since the epoch.
    pub changed: Option<i64>,
    /// Files without a title, artist, album or track number.
    pub untagged: usize,
}

impl From<&Album> for LibraryAlbum {
    fn from(a: &Album) -> Self {
        let text = |f: &str| {
            a.field(f).map(|v| match v {
                Value::Text(s) => s,
                Value::Number(n) => format!("{n:.0}"),
            })
        };
        Self {
            path: a.dir.to_string_lossy().into_owned(),
            album_artist: text("albumartist"),
            album: text("album"),
            year: text("year"),
            format: text("format").unwrap_or_default(),
            tracks: a.items.len(),
            added: a.items.iter().map(|i| i.added).min(),
            changed: a.items.iter().map(|i| i.mtime / 1_000_000_000).max(),
            untagged: a
                .items
                .iter()
                .map(|i| &i.track)
                .filter(|t| {
                    let blank =
                        |v: &Option<String>| v.as_deref().is_none_or(|v| v.trim().is_empty());
                    blank(&t.title) || blank(&t.artist) || blank(&t.album) || t.track.is_none()
                })
                .count(),
        }
    }
}

/// How long after an album is converted it counts as recently so.
const RECENT: i64 = 30 * 86_400;

#[derive(SimpleObject, Clone)]
pub struct SpareCopy {
    pub album: LibraryAlbum,
    /// Why this copy is the spare: "lossy copy of a lossless album", …
    pub reason: String,
    /// Where it went, once binned.
    pub binned_to: Option<String>,
}

/// Hand edits to one album's tags: fields set on every file, and fields set
/// on single files. See [`Library::edit_plan`].
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct TagEdits {
    pub album: Vec<sift::meta::Change>,
    pub tracks: Vec<(PathBuf, Vec<sift::meta::Change>)>,
}

impl TagEdits {
    pub fn is_empty(&self) -> bool {
        self.album.is_empty() && self.tracks.iter().all(|(_, c)| c.is_empty())
    }

    /// Every change to the file at `path`: the album's, then its own.
    pub fn for_file(&self, path: &Path) -> Vec<sift::meta::Change> {
        let mut out = self.album.clone();
        for (p, c) in &self.tracks {
            if p == path {
                out.extend(c.iter().cloned());
            }
        }
        out
    }

    /// A credit typed by hand no longer matches the file's list of artists
    /// and their ids, so those are cleared; Credit artists splits it again.
    pub fn clear_stale_credits(&mut self, tracks: &[sift::meta::Track]) {
        for t in tracks {
            let all = self.for_file(&t.path);
            let edits_field = |f: &str| all.iter().any(|(n, _)| n == f);
            let mut clear = Vec::new();
            if edits_field("artist") && !t.artists.is_empty() && !edits_field("artists") {
                clear.push(("artists".to_string(), None));
            }
            if edits_field("albumartist")
                && !t.album_artists.is_empty()
                && !edits_field("albumartists")
            {
                clear.push(("albumartists".to_string(), None));
            }
            if clear.is_empty() {
                continue;
            }
            match self.tracks.iter_mut().find(|(p, _)| *p == t.path) {
                Some((_, c)) => c.extend(clear),
                None => self.tracks.push((t.path.clone(), clear)),
            }
        }
    }

    /// These edits, and the disc numbers and totals `tracks`, the album's
    /// files, lack once edited. An edit that asks for nothing stays empty.
    fn with_totals(&self, tracks: &[sift::meta::Track]) -> Self {
        let mut out = self.clone();
        if self.is_empty() {
            return out;
        }
        let edited: Vec<sift::meta::Track> = tracks
            .iter()
            .map(|t| {
                let mut e = t.clone();
                e.apply(&self.for_file(&t.path));
                e
            })
            .collect();
        for (path, fill) in manage::totals(&edited) {
            match out.tracks.iter_mut().find(|(p, _)| *p == path) {
                Some((_, c)) => c.extend(fill),
                None => out.tracks.push((path, fill)),
            }
        }
        out
    }
}

/// What a hand edit would change. See [`Library::edit_plan`].
pub struct EditPlan {
    /// Each file and the fields that would change in it.
    pub files: Vec<(PathBuf, Vec<sift::meta::TagChange>)>,
    /// Where the edited tags would file the album.
    pub refile: Preview,
}

/// See [`Library::preview`].
pub enum Preview {
    InPlace,
    Refused(String),
    /// Every file, from and to: the tracks, and the rest of the folder when
    /// the whole album moves together.
    Moves(Vec<(PathBuf, PathBuf)>),
}

/// See [`Library::overview`].
pub struct Overview {
    pub duplicates: Vec<DuplicateSet>,
    /// Albums held in more than one format, each group the paths of one
    /// album's copies.
    pub formats: Vec<Vec<String>>,
    pub plan: Vec<AlbumMove>,
}

/// One copy of an album, as [`in_formats`] compares it.
pub(crate) struct HeldCopy<'a> {
    pub(crate) path: String,
    pub(crate) artist: String,
    pub(crate) album: String,
    pub(crate) format: String,
    pub(crate) tracks: Vec<&'a sift::meta::Track>,
}

impl<'a> HeldCopy<'a> {
    fn of(a: &'a Album) -> Option<Self> {
        let held = LibraryAlbum::from(a);
        Some(Self {
            path: held.path,
            artist: held.album_artist?,
            album: held.album?,
            format: held.format,
            tracks: a.items.iter().map(|i| &i.track).collect(),
        })
    }

    /// Whether this copy has all the music of `other`: a disc in common, and
    /// for each track of `other` one of its own that is the same recording.
    fn holds(&self, other: &Self) -> bool {
        let discs =
            |c: &Self| -> HashSet<u32> { c.tracks.iter().map(|t| t.disc.unwrap_or(1)).collect() };
        if discs(self).is_disjoint(&discs(other)) {
            return false;
        }
        let mut left = self.tracks.clone();
        other.tracks.iter().all(|t| {
            let found = left.iter().position(|own| same_recording(own, t));
            found.map(|i| left.remove(i)).is_some()
        })
    }
}

/// Whether two files hold one recording: lengths within 3 seconds, and the
/// same MusicBrainz recording id where both have one, the same title where
/// not. What a file does not say matches nothing. Titles must have the same
/// words, without sift's allowance for a misspelling or a guest credit.
fn same_recording(a: &sift::meta::Track, b: &sift::meta::Track) -> bool {
    const SLACK: std::time::Duration = std::time::Duration::from_secs(3);
    // A title without a letter or digit, such as "?", is compared as written.
    let name = |t: &sift::meta::Track| {
        let title = t.title.as_deref()?.trim();
        let words = sift::matching::normalise(title);
        let name = if words.is_empty() {
            title.into()
        } else {
            words
        };
        (!name.is_empty()).then_some(name)
    };
    let timed = !a.duration.is_zero() && !b.duration.is_zero();
    timed
        && a.duration.abs_diff(b.duration) <= SLACK
        && match (&a.mb_recording_id, &b.mb_recording_id) {
            (Some(a), Some(b)) => a == b,
            _ => name(a).is_some_and(|a| name(b) == Some(a)),
        }
}

/// Albums held more than once, and which copy to keep. Those whose tags name
/// neither the album nor a track are left out.
fn copies<'a>(cfg: &sift::Config, albums: &'a [Album]) -> Vec<manage::Duplicate<'a>> {
    let is_named = |album: &Album| {
        let first = album.items.first().map(|item| &item.track);
        let of_album = first.into_iter().flat_map(|t| [&t.mb_album_id, &t.album]);
        let of_tracks = album.items.iter().map(|item| &item.track.title);
        let mut names = of_album.chain(of_tracks).flatten();
        names.any(|name| !name.trim().is_empty())
    };
    let mut copies = manage::duplicates(cfg, albums);
    // Copies agree in these, or in the album's title.
    copies.retain(|copy| is_named(copy.keep));
    copies
}

/// An album's title without the brackets at its end that are only about
/// packaging, by the rule sift's [`manage::duplicates`] follows.
fn album_name(title: &str) -> String {
    use sift::matching::normalise;
    const ISSUE: &[&str] = &[
        "deluxe",
        "special",
        "limited",
        "collectors",
        "expanded",
        "anniversary",
        "remaster",
        "remastered",
        "reissue",
        "reissued",
        "bonus",
        "track",
        "tracks",
        "digital",
        "vinyl",
        "cd",
        "lp",
        "ep",
        "web",
        "flac",
        "24bit",
    ];
    // "Edition", a year or "25th". "2" may be the second of two discs.
    let is_beside = |w: &str| {
        let after = w.trim_start_matches(|c: char| c.is_ascii_digit());
        let ordinal = ["st", "nd", "rd", "th"].contains(&after);
        w == "edition" || after.len() < w.len() && (ordinal || after.is_empty() && w.len() == 4)
    };
    let mut name = title.trim();
    while let Some(open) = match name.chars().last() {
        Some(')') => name.rfind('('),
        Some(']') => name.rfind('['),
        _ => None,
    } {
        let bracket = name[open..].replace(['.', '\'', '\u{2019}'], "");
        // After another word, since a "the" that comes first is dropped.
        let plain = normalise(&format!("a {bracket}"));
        let words: Vec<&str> = plain.split(' ').skip(1).collect();
        let issued = words.iter().any(|w| ISSUE.contains(w))
            && words.iter().all(|w| ISSUE.contains(w) || is_beside(w));
        if open == 0 || !issued {
            break;
        }
        name = name[..open].trim_end();
    }
    normalise(name)
}

/// The albums held in more than one format: a lossy copy left behind by a
/// lossless upgrade, which [`manage::duplicates`] misses when the track
/// lists differ. Copies have the same artist and [`album_name`], and of any
/// two listed together the fuller [`HeldCopy::holds`] the other, so a yearly
/// series under one title is not taken for copies of it, nor two discs for
/// copies of each other because a third album has both.
pub(crate) fn in_formats(copies: &[HeldCopy]) -> Vec<Vec<String>> {
    let mut titled: HashMap<(String, String), Vec<&HeldCopy>> = HashMap::new();
    for c in copies {
        titled
            .entry((sift::matching::normalise(&c.artist), album_name(&c.album)))
            .or_default()
            .push(c);
    }
    let mut out = Vec::new();
    for mut held in titled.into_values() {
        held.sort_by_key(|c| std::cmp::Reverse(c.tracks.len()));
        let mut groups: Vec<Vec<&HeldCopy>> = Vec::new();
        for c in held {
            // One it adds a format to, before one it does not.
            let joins = groups
                .iter_mut()
                .filter(|g| g.iter().all(|fuller| fuller.holds(c)))
                .min_by_key(|g| g.iter().all(|other| other.format == c.format));
            match joins {
                Some(group) => group.push(c),
                None => groups.push(vec![c]),
            }
        }
        groups.retain(|g| g.iter().any(|c| c.format != g[0].format));
        out.extend(
            groups
                .iter()
                .map(|g| g.iter().map(|c| c.path.clone()).collect()),
        );
    }
    out
}

#[derive(SimpleObject, Clone)]
pub struct DuplicateSet {
    pub keep: LibraryAlbum,
    pub spares: Vec<SpareCopy>,
}

#[derive(SimpleObject)]
pub struct EnrichedAlbum {
    pub path: String,
    pub gain_db: Option<f64>,
    pub genres: Vec<String>,
    /// Release types given to an album that had none (`album`, `single`,
    /// `ep`…, primary first).
    pub release_types: Vec<String>,
    /// Tracks given lyrics.
    pub lyrics: usize,
    /// With `preview`, the files that would be given lyrics.
    pub lyric_files: Vec<String>,
    /// Artists credited one by one where the files named them only together.
    pub artists: Vec<String>,
    /// Where the change left the album filed, when that is somewhere else.
    pub to: Option<String>,
    pub problems: Vec<String>,
}

impl EnrichedAlbum {
    /// What a preview reports: the plan's additions, gain unmeasured.
    pub fn planned(path: String, p: &sift::EnrichPlan) -> Self {
        let mut artists: Vec<String> = Vec::new();
        for c in &p.credits.files {
            for a in c.artists.iter().chain(&c.album_artists) {
                if !artists.contains(a) {
                    artists.push(a.clone());
                }
            }
        }
        Self {
            path,
            gain_db: None,
            genres: p.genres.clone(),
            release_types: p.release_types.clone(),
            lyrics: p.lyrics.len(),
            lyric_files: p.lyrics.iter().map(|l| file_name(&l.path)).collect(),
            artists,
            to: None,
            problems: p.problems.clone(),
        }
    }
}

#[derive(SimpleObject)]
pub struct CreditedAlbum {
    pub path: String,
    /// Files given artist credits, or with `preview`, that would be.
    pub files: usize,
    pub artists: Vec<String>,
    /// With `preview`, each file's credits as they would be written.
    pub planned: Vec<CreditWrite>,
    /// Where the change left the album filed, when that is somewhere else.
    pub to: Option<String>,
    pub problems: Vec<String>,
}

/// The credits one file would be given. A list left empty is not written.
#[derive(SimpleObject, Clone)]
pub struct CreditWrite {
    /// The file's name within its album.
    pub file: String,
    pub artists: Vec<String>,
    pub artist_ids: Vec<String>,
    pub album_artists: Vec<String>,
    pub album_artist_ids: Vec<String>,
    /// The MusicBrainz release the credits come from; absent when the
    /// file's own credit was split by artists the library holds.
    pub release: Option<String>,
}

impl From<&sift::PlannedCredit> for CreditWrite {
    fn from(c: &sift::PlannedCredit) -> Self {
        Self {
            file: file_name(&c.path),
            artists: c.artists.clone(),
            artist_ids: c.artist_ids.clone(),
            album_artists: c.album_artists.clone(),
            album_artist_ids: c.album_artist_ids.clone(),
            release: c.release.clone(),
        }
    }
}

/// What converting an album's WAV, AIFF and ALAC files to FLAC did, or with
/// `preview`, would do.
#[derive(SimpleObject, Clone, Debug)]
pub struct Conversion {
    pub path: String,
    /// The files that convert, in order, within the album.
    pub files: Vec<String>,
    /// WAV, AIFF and ALAC files FLAC cannot hold exactly (floating point, or a
    /// lossy codec in the container). An album with any is left whole.
    pub left: Vec<String>,
    /// Why the album was not converted, when it was not: every file is as it
    /// was.
    pub error: Option<String>,
    /// Where the change left the album filed, when that is somewhere else.
    pub to: Option<String>,
    pub problems: Vec<String>,
}

impl Conversion {
    /// An album that could not be converted, and why.
    pub fn failed(path: &str, e: &anyhow::Error) -> Self {
        Self {
            path: path.to_string(),
            files: Vec::new(),
            left: Vec::new(),
            error: Some(format!("{e:#}")),
            to: None,
            problems: Vec::new(),
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// What re-importing an album did, or with `preview`, would do.
#[derive(SimpleObject, Clone)]
pub struct ReimportedAlbum {
    pub path: String,
    /// The release applied, or with `preview`, the closest found.
    pub release: Option<ReleaseMatch>,
    /// Why a re-import without a release id stopped, or with `preview`,
    /// would stop, for a choice.
    pub review: Option<String>,
    /// Where the album is filed afterwards.
    pub to: Option<String>,
    pub problems: Vec<String>,
}

#[derive(SimpleObject, Clone)]
pub struct ReleaseMatch {
    pub id: String,
    pub artist: String,
    pub title: String,
    pub date: Option<String>,
    pub distance: f64,
    pub missing: usize,
    pub extra: usize,
}

impl From<&sift::Candidate> for ReleaseMatch {
    fn from(c: &sift::Candidate) -> Self {
        Self {
            id: c.id.clone(),
            artist: c.artist.clone(),
            title: c.title.clone(),
            date: c.date.clone(),
            distance: c.distance,
            missing: c.missing,
            extra: c.extra,
        }
    }
}

#[derive(SimpleObject, Clone)]
pub struct AlbumMove {
    pub from: String,
    /// The album's new directory; absent when it was refused.
    pub to: Option<String>,
    /// Why the album was left where it is.
    pub refused: Option<String>,
    pub files: usize,
}

/// One album's edits for [`Library::edit_many`].
#[derive(Debug)]
pub struct AlbumEdit {
    pub dir: String,
    pub edits: TagEdits,
    /// The files as the edits were worked out from, when they were: a file
    /// that reads differently by the time it is written is refused rather
    /// than written over.
    pub read: Option<Vec<sift::meta::Track>>,
}

/// Every album's edits name only editable fields, and no album is given
/// twice.
pub fn check_batch(albums: &[AlbumEdit]) -> anyhow::Result<()> {
    for (i, a) in albums.iter().enumerate() {
        check_editable(&a.edits)?;
        if albums[..i].iter().any(|b| b.dir == a.dir) {
            anyhow::bail!("{} is given more than once", a.dir);
        }
    }
    Ok(())
}

/// One track an album holds as more than one file.
pub struct Doubled {
    pub keep: String,
    /// The other files, and whether each holds the same samples as `keep`.
    pub spare: Vec<(String, bool)>,
}

/// The tracks `tracks` holds more than once: same disc, number and title, and
/// the same kind of file, so the naming rules give them one name.
fn doubled<'a>(
    tracks: impl IntoIterator<Item = &'a sift::meta::Track>,
) -> Vec<Vec<&'a sift::meta::Track>> {
    let mut sets = std::collections::BTreeMap::<_, Vec<_>>::new();
    for t in tracks {
        let (Some(n), Some(title)) = (t.track, &t.title) else {
            continue;
        };
        let ext = t.path.extension().map(|e| e.to_ascii_lowercase());
        sets.entry((t.disc.unwrap_or(1), n, title.to_lowercase(), ext))
            .or_default()
            .push(t);
    }
    let mut sets: Vec<_> = sets.into_values().filter(|s| s.len() > 1).collect();
    for set in &mut sets {
        set.sort_by(|a, b| a.path.cmp(&b.path));
    }
    sets
}

/// Why `album` stays where it is, put as what to do about it when tracks
/// held twice are the reason.
fn why_left(album: &Album, why: String) -> String {
    let n = doubled(album.items.iter().map(|i| &i.track)).len();
    if n == 0 || !why.contains("would both be filed as") {
        return why;
    }
    format!(
        "{n} {} more than once, and two files cannot take one name. Open the album to bin the spare files",
        if n == 1 {
            "track is here"
        } else {
            "tracks are here"
        }
    )
}

/// Terms that match exactly the albums at `paths`, as alternatives.
pub fn by_path<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut query = Vec::new();
    for p in paths {
        if !query.is_empty() {
            query.push(",".to_string());
        }
        query.push(format!("path:={p}"));
    }
    query
}

/// Edits only name fields `meta::set` writes.
fn check_editable(edits: &TagEdits) -> anyhow::Result<()> {
    let all = edits
        .album
        .iter()
        .chain(edits.tracks.iter().flat_map(|(_, c)| c));
    for (field, _) in all {
        if !sift::meta::EDITABLE.contains(&field.as_str()) {
            anyhow::bail!("{field} is not a field that can be edited");
        }
    }
    Ok(())
}

/// How many music files are under `dir`, at any depth.
pub async fn audio_files(dir: &Path) -> usize {
    let mut n = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(mut entries) = tokio::fs::read_dir(&d).await else {
            continue;
        };
        while let Ok(Some(e)) = entries.next_entry().await {
            match e.file_type().await {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(_) if crate::folders::is_audio_name(&e.file_name().to_string_lossy()) => n += 1,
                _ => {}
            }
        }
    }
    n
}

/// How many reads of the index may run at once.
const READERS: usize = 4;

impl Library {
    pub fn open(
        index: &Path,
        tagger: std::sync::Arc<sift::Importer>,
        bin: PathBuf,
    ) -> anyhow::Result<Self> {
        let covered_file = index.with_file_name("covered.json");
        let covered = std::fs::read(&covered_file).unwrap_or_default();
        Ok(Self {
            writer: Mutex::new(sift::library::Library::open(index)?.with_workers(2)),
            readers: (0..READERS)
                .map(|_| Ok(Mutex::new(sift::library::Library::open(index)?)))
                .collect::<anyhow::Result<_>>()?,
            next_reader: AtomicU64::new(0),
            writes: Default::default(),
            stale: tokio::sync::Notify::new(),
            stale_dirs: Default::default(),
            generation: AtomicU64::new(0),
            overview: Mutex::new(None),
            last_overview: parking_lot::Mutex::new(None),
            overviews: AtomicU64::new(0),
            quiet: AtomicU64::new(0),
            all: Mutex::new(None),
            covered: parking_lot::Mutex::new(serde_json::from_slice(&covered).unwrap_or_default()),
            covered_file,
            cfg: tagger.cfg.clone(),
            bin,
            tagger,
            http: crate::jobs::web_client().build()?,
        })
    }

    pub fn root(&self) -> &Path {
        &self.cfg.directory
    }

    /// The same as the paths of albums are written, which begin with it.
    pub fn root_text(&self) -> String {
        self.root().to_string_lossy().into_owned()
    }

    /// Where spare and replaced copies go.
    pub fn bin(&self) -> &Path {
        &self.bin
    }

    /// Bring the index up to date with the files. Incremental: only files
    /// whose size or modification time changed are read.
    fn refresh(&self, index: &mut sift::library::Library) -> anyhow::Result<()> {
        let report = tokio::task::block_in_place(|| index.update(&self.cfg.directory))?;
        if report.added + report.changed + report.removed > 0 {
            self.bump();
            tracing::info!(
                added = report.added,
                changed = report.changed,
                removed = report.removed,
                unreadable = report.failed.len(),
                "library index updated"
            );
        }
        Ok(())
    }

    /// Bring the index up to date for the albums at `dirs` only, without
    /// walking the rest of the library. An album no longer there is dropped
    /// from the index. Empty `dirs` means the whole library.
    fn refresh_in(&self, index: &mut sift::library::Library, dirs: &[&str]) -> anyhow::Result<()> {
        if dirs.is_empty() {
            return self.refresh(index);
        }
        for dir in dirs {
            let dir = Path::new(dir);
            if !dir.starts_with(&self.cfg.directory) {
                return self.refresh(index);
            }
            let changes = tokio::task::block_in_place(|| -> anyhow::Result<usize> {
                if dir.is_dir() {
                    let r = index.update(dir)?;
                    return Ok(r.added + r.changed + r.removed);
                }
                let gone: Vec<PathBuf> = index
                    .albums_in([dir])?
                    .into_iter()
                    .flat_map(|a| a.items.into_iter().map(|i| i.track.path))
                    .collect();
                index.forget_all(gone.iter().map(PathBuf::as_path))?;
                Ok(gone.len())
            })?;
            // For each folder, so an error on a later one leaves no change
            // unannounced.
            if changes > 0 {
                self.bump();
            }
        }
        Ok(())
    }

    /// Keep the index following the files: at startup, whenever
    /// [`Self::changed`] or [`Self::changed_in`] is called, and every so
    /// often for changes made outside this service. Requests that arrive
    /// during a refresh coalesce into one more.
    pub async fn follow(&self) {
        const EVERY: std::time::Duration = std::time::Duration::from_secs(15 * 60);
        // When the whole library is next due a walk, however many albums are
        // refreshed on their own before then.
        let mut due = tokio::time::Instant::now();
        loop {
            let dirs = std::mem::take(&mut *self.stale_dirs.lock());
            let mut whole =
                dirs.contains(&self.cfg.directory) || tokio::time::Instant::now() >= due;
            if whole || !dirs.is_empty() {
                let mut index = self.writer.lock().await;
                if !whole {
                    let dirs: Vec<_> = dirs.iter().map(|d| d.to_string_lossy()).collect();
                    let dirs: Vec<_> = dirs.iter().map(AsRef::as_ref).collect();
                    if let Err(e) = self.refresh_in(&mut index, &dirs) {
                        tracing::warn!(error = %e, "album index update failed; reading the whole library");
                        whole = true;
                    }
                }
                if whole {
                    if let Err(e) = self.refresh(&mut index) {
                        tracing::warn!(error = %e, "library index update failed");
                    }
                    due = tokio::time::Instant::now() + EVERY;
                }
            }
            // Worked out now, so the next look at the library does not wait.
            if let Err(e) = self.overview().await {
                tracing::warn!(error = %e, "library overview failed");
            }
            tokio::select! {
                () = self.stale.notified() => {}
                () = tokio::time::sleep_until(due) => {}
            }
        }
    }

    /// Scan the whole library now, as the refresh loop would.
    #[cfg(test)]
    pub(crate) async fn rescan(&self) -> anyhow::Result<()> {
        self.write(&[]).await.map(drop)
    }

    fn bump(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.tell();
    }

    /// Has the pages showing the library load it again.
    fn tell(&self) {
        if self.quiet.load(Ordering::SeqCst) == 0 {
            live::changed([Topic::Library]);
        }
    }

    /// Has the pages told of the library once, when this is dropped, however
    /// often it changes until then: a run changes it with every album, and
    /// they show it as the run found it.
    pub(crate) fn quiet(&self) -> Quiet<'_> {
        self.quiet.fetch_add(1, Ordering::SeqCst);
        Quiet(self)
    }

    /// How many times the index has changed, and the overview been worked out.
    pub(crate) fn version(&self) -> (u64, u64) {
        (
            self.generation.load(Ordering::SeqCst),
            self.overviews.load(Ordering::SeqCst),
        )
    }

    /// The whole library's duplicates and re-file plan, worked out once per
    /// change to the index. Concurrent callers wait for one computation.
    pub async fn overview(&self) -> anyhow::Result<Arc<Overview>> {
        let mut cached = self.overview.lock().await;
        // Read before the albums: a change landing during the computation
        // leaves this generation behind, and the next call works it out again.
        let generation = self.generation.load(Ordering::SeqCst);
        if let Some((at, overview)) = cached.as_ref()
            && *at == generation
        {
            return Ok(overview.clone());
        }
        let albums = self.all().await?;
        let started = std::time::Instant::now();
        let overview = Arc::new(tokio::task::block_in_place(|| Overview {
            duplicates: self.duplicates_of(&albums),
            formats: in_formats(&albums.iter().filter_map(HeldCopy::of).collect::<Vec<_>>()),
            plan: self.plan_of(&albums),
        }));
        tracing::debug!(albums = albums.len(), took = ?started.elapsed(), "library overview worked out");
        *cached = Some((generation, overview.clone()));
        *self.last_overview.lock() = Some(overview.clone());
        self.overviews.fetch_add(1, Ordering::SeqCst);
        self.tell();
        Ok(overview)
    }

    /// The overview, or while the next is being worked out (as it is after
    /// every import), the last one: what only labels albums on a page.
    pub async fn overview_soon(&self) -> anyhow::Result<Arc<Overview>> {
        let last = self.last_overview.lock().clone();
        match (self.overview.try_lock(), last) {
            (Err(_), Some(last)) => Ok(last),
            (guard, _) => {
                drop(guard);
                self.overview().await
            }
        }
    }

    fn duplicates_of(&self, albums: &[Album]) -> Vec<DuplicateSet> {
        copies(&self.cfg, albums)
            .into_iter()
            .map(|d| DuplicateSet {
                keep: LibraryAlbum::from(d.keep),
                spares: d
                    .others
                    .iter()
                    .map(|(album, reason)| SpareCopy {
                        album: LibraryAlbum::from(*album),
                        reason: reason.to_string(),
                        binned_to: None,
                    })
                    .collect(),
            })
            .collect()
    }

    fn plan_of(&self, albums: &[Album]) -> Vec<AlbumMove> {
        albums
            .iter()
            .filter_map(|album| {
                let from = album.dir.to_string_lossy().into_owned();
                match manage::plan_move(&self.cfg, album) {
                    Plan::InPlace => None,
                    Plan::Refused(why) => Some(AlbumMove {
                        from,
                        to: None,
                        refused: Some(why_left(album, why)),
                        files: 0,
                    }),
                    Plan::Moves(moves) => Some(AlbumMove {
                        from,
                        to: moves
                            .first()
                            .and_then(|m| m.to.parent())
                            .map(|p| p.to_string_lossy().into_owned()),
                        refused: None,
                        files: moves.len(),
                    }),
                }
            })
            .collect()
    }

    /// The files changed under the index: have it read them again soon.
    pub fn changed(&self) {
        self.stale_dirs.lock().insert(self.cfg.directory.clone());
        self.stale.notify_one();
    }

    /// [`Self::changed`] for the files under `dir` alone, without a walk of
    /// the rest of the library.
    pub fn changed_in(&self, dir: &Path) {
        self.stale_dirs.lock().insert(dir.to_path_buf());
        self.stale.notify_one();
    }

    /// The folder holding every one of the `files` music files an import
    /// filed, given the one its first file went to, which is all sift names.
    /// A path template can give each disc or artist a folder: a disc's stands
    /// for the album's above it, and otherwise, with files elsewhere, it is
    /// the whole library.
    pub async fn filed_under(&self, dir: PathBuf, files: usize) -> PathBuf {
        if audio_files(&dir).await >= files {
            return dir;
        }
        let disc = dir
            .file_name()
            .is_some_and(|n| crate::folders::is_disc(&n.to_string_lossy()));
        match dir.parent() {
            Some(album) if disc && audio_files(album).await >= files => album.to_path_buf(),
            _ => self.cfg.directory.clone(),
        }
    }

    /// The writer, after bringing the index up to date for the albums at
    /// `dirs` (the whole library when empty): a change is made only to what
    /// is there now. A change to named albums reads only those, so it does
    /// not wait on a walk of the whole share.
    async fn write(
        &self,
        dirs: &[&str],
    ) -> anyhow::Result<tokio::sync::MutexGuard<'_, sift::library::Library>> {
        let mut index = self.writer.lock().await;
        self.refresh_in(&mut index, dirs)?;
        Ok(index)
    }

    /// Run `write` in a task of its own and wait for it. A caller that stops
    /// waiting (a client that timed out, a dropped connection) cannot leave
    /// it part done: it carries on to completion or to its own error, and
    /// its outcome is logged either way, panics included.
    pub async fn detached<T, F, Fut>(
        self: &Arc<Self>,
        what: &'static str,
        write: F,
    ) -> anyhow::Result<T>
    where
        F: FnOnce(Arc<Self>) -> Fut,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        let write = write(self.clone());
        let task = self.writes.spawn(async move {
            let started = std::time::Instant::now();
            let outcome = write.await;
            match &outcome {
                Ok(_) => {
                    tracing::info!(write = what, took = ?started.elapsed(), "library write finished")
                }
                Err(e) => tracing::warn!(
                    write = what,
                    took = ?started.elapsed(),
                    error = format!("{e:#}"),
                    "library write failed"
                ),
            }
            outcome
        });
        task.await.unwrap_or_else(|e| {
            tracing::error!(write = what, error = %e, "library write stopped");
            Err(anyhow::anyhow!("{what} stopped: {e}"))
        })
    }

    /// Let the writes in progress finish. Nothing takes one up again that the
    /// process stops halfway.
    pub async fn drain(&self) {
        self.writes.close();
        self.writes.wait().await;
    }

    /// A reader: the first free, or when all are busy, the next in turn.
    async fn reader(&self) -> tokio::sync::MutexGuard<'_, sift::library::Library> {
        for r in &self.readers {
            if let Ok(guard) = r.try_lock() {
                return guard;
            }
        }
        let n = self.next_reader.fetch_add(1, Ordering::Relaxed) as usize % self.readers.len();
        self.readers[n].lock().await
    }

    /// Albums matching `query`, from the index as it stands.
    async fn read(&self, query: &[String]) -> anyhow::Result<Vec<Album>> {
        let query = Query::parse(query)?;
        let index = self.reader().await;
        Ok(tokio::task::block_in_place(|| index.albums(&query))?)
    }

    /// Every album, read once per generation. Read before the albums, as in
    /// [`Self::overview`], so a change landing meanwhile is read next time.
    async fn all(&self) -> anyhow::Result<Arc<Vec<Album>>> {
        let mut cached = self.all.lock().await;
        let generation = self.generation.load(Ordering::SeqCst);
        if let Some((at, all)) = cached.as_ref()
            && *at == generation
        {
            return Ok(all.clone());
        }
        let all = Arc::new(self.read(&[]).await?);
        *cached = Some((generation, all.clone()));
        Ok(all)
    }

    /// Albums matching `query`, from the albums as last read. Changes made
    /// through this service read the index directly, since a change made a
    /// moment ago may not have moved the generation yet.
    pub async fn albums(&self, query: &[String]) -> anyhow::Result<Vec<LibraryAlbum>> {
        let query = Query::parse(query)?;
        let all = self.all().await?;
        Ok(tokio::task::block_in_place(|| {
            sorted(
                all.iter().filter(|a| query.matches_album(a)).collect(),
                &query,
            )
            .into_iter()
            .map(LibraryAlbum::from)
            .collect()
        }))
    }

    /// The path of the album that `is` picks out, among the albums as last
    /// read if it is there. A run changes the library with every album, and
    /// a page of pictures would have them all read again for each.
    pub async fn path_of(&self, is: impl Fn(&str) -> bool) -> anyhow::Result<Option<String>> {
        let find = |all: &[Album]| {
            let mut paths = all.iter().map(|a| a.dir.to_string_lossy());
            paths.find(|p| is(p)).map(|p| p.into_owned())
        };
        let last = self.all.lock().await.as_ref().map(|(_, all)| all.clone());
        match last.and_then(|all| find(&all)) {
            Some(path) => Ok(Some(path)),
            None => Ok(find(&self.all().await?)),
        }
    }

    /// When the art of `album` last changed, as far as is known without
    /// reading its folder, in seconds since the epoch.
    pub fn art_changed(&self, album: &LibraryAlbum) -> i64 {
        let covered = self.covered.lock().get(&album.path).copied();
        album.changed.max(covered).unwrap_or_default()
    }

    /// The same for each of the albums at `dirs` that the index holds.
    pub async fn art_changed_in(&self, dirs: &[&str]) -> anyhow::Result<HashMap<String, i64>> {
        let index = self.reader().await;
        let dirs = dirs.iter().map(Path::new);
        let albums = tokio::task::block_in_place(|| index.albums_in(dirs))?;
        let albums = albums.iter().map(LibraryAlbum::from);
        Ok(albums
            .map(|a| (a.path.clone(), self.art_changed(&a)))
            .collect())
    }

    fn cover_written(&self, dir: &str, at: i64) {
        let mut covered = self.covered.lock();
        covered.insert(dir.to_string(), at);
        let part = self.covered_file.with_extension("part");
        let written = serde_json::to_vec(&*covered)
            .map_err(std::io::Error::from)
            .and_then(|all| std::fs::write(&part, all))
            .and_then(|()| std::fs::rename(&part, &self.covered_file));
        if let Err(e) = written {
            tracing::warn!(error = %e, "could not keep when a cover was written");
        }
    }

    /// Albums held more than once. With `bin`, every spare copy is moved to
    /// the bin.
    pub async fn duplicates(
        &self,
        query: &[String],
        bin: bool,
    ) -> anyhow::Result<Vec<DuplicateSet>> {
        if !bin {
            if query.is_empty() {
                return Ok(self.overview().await?.duplicates.clone());
            }
            let albums = self.read(query).await?;
            return Ok(tokio::task::block_in_place(|| self.duplicates_of(&albums)));
        }
        let mut index = self.write(&[]).await?;
        let albums = tokio::task::block_in_place(|| index.albums(&Query::parse(query)?))?;
        let mut out = Vec::new();
        for d in copies(&self.cfg, &albums) {
            let mut spares = Vec::new();
            for (album, reason) in &d.others {
                // One spare that cannot move (the bin holds that path) is
                // reported and the rest still go.
                let to = match manage::bin(&mut index, &self.cfg.directory, &self.bin, album).await
                {
                    Ok(to) => to,
                    Err(e) => {
                        spares.push(SpareCopy {
                            album: LibraryAlbum::from(*album),
                            reason: format!("{reason}; not binned: {e}"),
                            binned_to: None,
                        });
                        continue;
                    }
                };
                self.bump();
                tracing::info!(
                    from = %album.dir.display(),
                    to = %to.display(),
                    reason,
                    "binned a spare copy"
                );
                spares.push(SpareCopy {
                    album: LibraryAlbum::from(*album),
                    reason: reason.to_string(),
                    binned_to: Some(to.to_string_lossy().into_owned()),
                });
            }
            out.push(DuplicateSet {
                keep: LibraryAlbum::from(d.keep),
                spares,
            });
        }
        Ok(out)
    }

    /// Where binning the album at `dir` would put it, or why it cannot be
    /// binned: the bin already holds that path, or it is not in the library.
    pub fn bin_destination(&self, dir: &str) -> Result<PathBuf, String> {
        let rel = Path::new(dir)
            .strip_prefix(&self.cfg.directory)
            .map_err(|_| "not under the library".to_string())?;
        let dest = self.bin.join(rel);
        if dest.exists() {
            return Err(format!("the bin already holds {}", dest.display()));
        }
        Ok(dest)
    }

    /// Move the album at `dir` to the bin, whether or not another copy is
    /// held. Nothing is deleted.
    pub async fn bin_album(&self, dir: &str) -> anyhow::Result<PathBuf> {
        self.bin_albums(&[dir])
            .await?
            .pop()
            .expect("one outcome per album")
    }

    /// [`Self::bin_album`] for each of `dirs`, under one hold of the index:
    /// each album's outcome, in order.
    pub async fn bin_albums(&self, dirs: &[&str]) -> anyhow::Result<Vec<anyhow::Result<PathBuf>>> {
        let mut index = self.write(dirs).await?;
        let albums = tokio::task::block_in_place(|| {
            index.albums(&Query::parse(&by_path(dirs.iter().copied()))?)
        })?;
        let mut out = Vec::new();
        for dir in dirs {
            let Some(album) = albums.iter().find(|a| a.dir == Path::new(dir)) else {
                out.push(Err(anyhow::anyhow!("no longer in the library")));
                continue;
            };
            let to = manage::bin(&mut index, &self.cfg.directory, &self.bin, album).await;
            if let Ok(to) = &to {
                self.bump();
                tracing::info!(from = dir, to = %to.display(), "binned an album");
            }
            out.push(to.map_err(anyhow::Error::from));
        }
        Ok(out)
    }

    /// [`Self::bin_album`], only while `kept`, the copy of the album that
    /// stays, is in the library. The check and the move share one hold of the
    /// index, so no other change made through it can bin `kept` in between.
    /// With `spare`, sift must also still call `dir` the spare of the two.
    pub async fn bin_copy(&self, dir: &str, kept: &str, spare: bool) -> anyhow::Result<PathBuf> {
        let mut index = self.write(&[dir, kept]).await?;
        let albums = tokio::task::block_in_place(|| index.albums_in([dir, kept].map(Path::new)))?;
        let at = |dir: &str| albums.iter().find(|a| a.dir == Path::new(dir));
        let album = at(dir).ok_or_else(|| anyhow::anyhow!("no longer in the library"))?;
        anyhow::ensure!(
            dir != kept && at(kept).is_some(),
            "the copy to keep, {}, is no longer in the library; left where it is",
            within(&self.root_text(), Path::new(kept))
        );
        if spare {
            let copies = tokio::task::block_in_place(|| copies(&self.cfg, &albums));
            anyhow::ensure!(
                copies.iter().any(|c| c.keep.dir == Path::new(kept)),
                "no longer a spare copy; left where it is"
            );
        }
        let to = manage::bin(&mut index, &self.cfg.directory, &self.bin, album).await?;
        self.bump();
        tracing::info!(from = dir, to = %to.display(), kept, "binned a copy");
        Ok(to)
    }

    /// Every artist the library holds an album by: what a collaboration's
    /// credit is split against.
    pub async fn known_artists(&self) -> anyhow::Result<sift::credits::Known> {
        let albums = self.read(&[]).await?;
        Ok(sift::credits::Known::from_albums(&albums))
    }

    /// Add gain, genres, release types, lyrics and each artist's credit to matching
    /// albums, as every new import gets. Rewrites tags (only those fields)
    /// across what the query matches, so it is for a deliberate backfill.
    pub async fn enrich(&self, query: &[String]) -> anyhow::Result<Vec<EnrichedAlbum>> {
        let known = self.known_artists().await?;
        self.enrich_with(query, &known).await
    }

    /// [`Self::enrich`] against artists already listed, for a caller
    /// enriching album by album that should not read the index each time.
    pub async fn enrich_with(
        &self,
        query: &[String],
        known: &sift::credits::Known,
    ) -> anyhow::Result<Vec<EnrichedAlbum>> {
        let mut out = Vec::new();
        for a in self.read(query).await? {
            let mut e = self.tagger.enrich(&a.dir, known).await?;
            let path = a.dir.to_string_lossy().into_owned();
            let to = self.settle(&path, &mut e.problems).await;
            out.push(EnrichedAlbum {
                path,
                gain_db: e.gain_db,
                genres: e.genres,
                release_types: e.release_types,
                lyrics: e.lyrics,
                lyric_files: Vec::new(),
                artists: e.artists,
                to,
                problems: e.problems,
            });
        }
        self.changed();
        Ok(out)
    }

    /// Credit each artist on matching albums whose files name them only in
    /// one string: from their MusicBrainz release, or by splitting the
    /// credit where every part is an artist the library holds, as listed in
    /// `known`. Files that already carry the credits are left alone, so it
    /// can run again.
    pub async fn credit_with(
        &self,
        query: &[String],
        known: &sift::credits::Known,
    ) -> anyhow::Result<Vec<CreditedAlbum>> {
        let mut out = Vec::new();
        for a in self.read(query).await? {
            // One unreadable album (moved since the index last looked, a
            // corrupt file) is reported and passed over, so a long run
            // still finishes.
            let mut c = match self.tagger.credit(&a.dir, known).await {
                Ok(c) => c,
                Err(e) => sift::Credited {
                    problems: vec![format!("{e:#}")],
                    ..Default::default()
                },
            };
            if c.files == 0 && c.problems.is_empty() {
                continue;
            }
            let path = a.dir.to_string_lossy().into_owned();
            let to = match c.files {
                0 => None,
                _ => self.settle(&path, &mut c.problems).await,
            };
            out.push(CreditedAlbum {
                path,
                files: c.files,
                artists: c.artists,
                planned: Vec::new(),
                to,
                problems: c.problems,
            });
        }
        self.changed();
        Ok(out)
    }

    /// What [`Self::credit`] would write to matching albums, writing
    /// nothing. Albums with nothing to credit are left out.
    pub async fn credit_plan(
        &self,
        query: &[String],
        known: &sift::credits::Known,
    ) -> anyhow::Result<Vec<CreditedAlbum>> {
        let mut out = Vec::new();
        for a in self.read(query).await? {
            let plan = match self.tagger.credit_plan(&a.dir, known).await {
                Ok(p) => p,
                Err(e) => sift::CreditPlan {
                    problems: vec![format!("{e:#}")],
                    ..Default::default()
                },
            };
            if plan.files.is_empty() && plan.problems.is_empty() {
                continue;
            }
            let mut artists: Vec<String> = Vec::new();
            for c in &plan.files {
                for a in c.artists.iter().chain(&c.album_artists) {
                    if !artists.contains(a) {
                        artists.push(a.clone());
                    }
                }
            }
            out.push(CreditedAlbum {
                path: a.dir.to_string_lossy().into_owned(),
                files: plan.files.len(),
                artists,
                planned: plan.files.iter().map(CreditWrite::from).collect(),
                to: None,
                problems: plan.problems,
            });
        }
        Ok(out)
    }

    /// What enriching the album at `dir` would add, writing nothing.
    pub async fn enrich_plan(
        &self,
        dir: &str,
        known: &sift::credits::Known,
    ) -> anyhow::Result<sift::EnrichPlan> {
        Ok(self.tagger.enrich_plan(Path::new(dir), known).await?)
    }

    /// The files of the album at `dir` and the tags each carries, read from
    /// the files now rather than the index.
    pub async fn tracks(&self, dir: &str) -> anyhow::Result<Vec<sift::meta::Track>> {
        let mut tracks = self.tagger.tracks(Path::new(dir)).await?;
        tracks.sort_by_key(|t| (t.disc, t.track, t.path.clone()));
        Ok(tracks)
    }

    /// Every field re-tagging the album at `dir` from `release_id` would
    /// change, file by file, and where each file would go. Changes nothing.
    pub async fn retag_plan(&self, dir: &str, release_id: &str) -> anyhow::Result<sift::Retag> {
        Ok(self.tagger.retag_plan(Path::new(dir), release_id).await?)
    }

    /// What `edits` would change in each of `tracks`, the files of the
    /// album at `dir` as just read, and where the edited tags would file
    /// it. Changes nothing.
    pub async fn edit_plan(
        &self,
        dir: &str,
        tracks: &[sift::meta::Track],
        edits: &TagEdits,
    ) -> anyhow::Result<EditPlan> {
        check_editable(edits)?;
        let edits = &edits.with_totals(tracks);
        let edited: Vec<sift::meta::Track> = tracks
            .iter()
            .map(|t| {
                let mut e = t.clone();
                e.apply(&edits.for_file(&t.path));
                e
            })
            .collect();
        let files = tracks
            .iter()
            .zip(&edited)
            .map(|(t, e)| (t.path.clone(), sift::meta::diff(t, e)))
            .collect();
        let Some(mut album) = self
            .read(&[format!("path:={dir}")])
            .await?
            .into_iter()
            .next()
        else {
            anyhow::bail!("{dir} is no longer in the library");
        };
        // The move is planned from the tags just read, edited, rather than
        // the index's copy of them.
        for item in &mut album.items {
            if let Some(e) = edited.iter().find(|e| e.path == item.track.path) {
                item.track = e.clone();
            } else {
                let changes = edits.for_file(&item.track.path);
                item.track.apply(&changes);
            }
        }
        let refile = match tokio::task::block_in_place(|| manage::plan_move(&self.cfg, &album)) {
            Plan::InPlace => Preview::InPlace,
            Plan::Refused(why) => Preview::Refused(why_left(&album, why)),
            Plan::Moves(moves) => {
                Preview::Moves(moves.into_iter().map(|m| (m.from, m.to)).collect())
            }
        };
        Ok(EditPlan { files, refile })
    }

    /// Write each album's edits, all or nothing: every album and file is
    /// checked before anything is written, and if a write fails, the files
    /// already written get their edited fields back as they read. Then the
    /// albums are re-filed together where their new tags put them: moved
    /// (`to`), left with the reason (`refused`), or in place (neither); one
    /// that cannot be is reported as refused, its tags already written.
    pub async fn edit_many(&self, albums: &[AlbumEdit]) -> anyhow::Result<Vec<AlbumMove>> {
        check_batch(albums)?;
        {
            let dirs: Vec<&str> = albums.iter().map(|a| a.dir.as_str()).collect();
            let _index = self.write(&dirs).await?;
            // Each file to write: its changes, the fields as they read, and
            // whether writing them drops MusicBrainz artist ids an undo
            // cannot put back.
            let mut writes = Vec::new();
            for a in albums {
                let dir = &a.dir;
                if self.read(&[format!("path:={dir}")]).await?.is_empty() {
                    anyhow::bail!("{dir} is not an album in the library");
                }
                let tracks = self.tagger.tracks(Path::new(dir)).await?;
                if let Some((p, _)) = a
                    .edits
                    .tracks
                    .iter()
                    .find(|(p, _)| !tracks.iter().any(|t| &t.path == p))
                {
                    anyhow::bail!("{} is not a file of {dir}", p.display());
                }
                let edits = a.edits.with_totals(&tracks);
                for t in tracks {
                    let changes = edits.for_file(&t.path);
                    if changes.is_empty() {
                        continue;
                    }
                    if let Some(read) = &a.read
                        && read
                            .iter()
                            .find(|r| r.path == t.path)
                            .is_none_or(|r| !sift::meta::diff(r, &t).is_empty())
                    {
                        anyhow::bail!(
                            "{} changed since it was read; read it again",
                            t.path.display()
                        );
                    }
                    writable(&t.path)?;
                    let undo: Vec<_> = changes
                        .iter()
                        .map(|(f, _)| (f.clone(), t.field(f)))
                        .collect();
                    let drops_ids = changes.iter().any(|(f, _)| {
                        (f == "artists" && !t.mb_artist_ids.is_empty())
                            || (f == "albumartists" && !t.mb_album_artist_ids.is_empty())
                    });
                    writes.push((t.path, changes, undo, drops_ids));
                }
            }
            for (i, (path, changes, ..)) in writes.iter().enumerate() {
                let Err(e) = tokio::task::block_in_place(|| sift::meta::set(path, changes)) else {
                    continue;
                };
                let mut stuck = Vec::new();
                for (p, _, undo, _) in writes[..i].iter().rev() {
                    if let Err(u) = tokio::task::block_in_place(|| sift::meta::set(p, undo)) {
                        tracing::error!(file = %p.display(), error = %u, "could not undo an edit");
                        stuck.push(p.display().to_string());
                    }
                }
                self.bump();
                let mut outcome = if i == 0 {
                    "nothing was written".to_string()
                } else if stuck.is_empty() {
                    "the files already written were put back as they read".to_string()
                } else {
                    format!("these keep the edit: {}", stuck.join(", "))
                };
                if writes[..i].iter().any(|w| w.3) {
                    outcome.push_str(
                        "; MusicBrainz artist ids cleared with a credit list were not restored",
                    );
                }
                return Err(
                    anyhow::Error::new(e).context(format!("writing {}; {outcome}", path.display()))
                );
            }
            self.bump();
        }
        tracing::info!(albums = ?albums, "edited tags");
        let dirs: Vec<&str> = albums.iter().map(|a| a.dir.as_str()).collect();
        let mut moves = Vec::new();
        let refiled = self
            .refile_each(&by_path(dirs.iter().copied()), &dirs, |m| moves.push(m))
            .await;
        Ok(dirs
            .into_iter()
            .map(|dir| {
                moves
                    .iter()
                    .position(|m| m.from == dir)
                    .map(|i| moves.swap_remove(i))
                    .unwrap_or_else(|| AlbumMove {
                        from: dir.to_string(),
                        to: None,
                        refused: refiled
                            .as_ref()
                            .err()
                            .map(|e| format!("tags written; not re-filed: {e:#}")),
                        files: 0,
                    })
            })
            .collect())
    }

    /// How the album at `dir` lines up against one release. Changes nothing.
    pub async fn compare(&self, dir: &str, release_id: &str) -> anyhow::Result<sift::Comparison> {
        Ok(self.tagger.compare(Path::new(dir), release_id).await?)
    }

    /// The release named by what was pasted for the album at `dir`, as
    /// [`release_from`] reads it.
    pub async fn release_from(&self, dir: &str, pasted: &str) -> anyhow::Result<String> {
        release_from(&self.tagger, Path::new(dir), pasted).await
    }

    /// The release re-importing the album at `dir` would match, and how its
    /// files line up against it. Changes nothing.
    pub async fn rematch(&self, dir: &str) -> anyhow::Result<sift::Rematch> {
        Ok(self.tagger.rematch(Path::new(dir)).await?)
    }

    /// Match the album at `dir` against MusicBrainz again and retag it,
    /// moving it if the new tags file it elsewhere. With `release_id`, that
    /// release is applied, as when a person answers a review; without, the
    /// closest is applied only when it is close and complete.
    pub async fn reimport(
        &self,
        dir: &str,
        release_id: Option<&str>,
    ) -> anyhow::Result<ReimportedAlbum> {
        // Held so no other change moves files while this one does.
        let mut index = self.write(&[dir]).await?;
        let added = self
            .read(&[format!("path:={dir}")])
            .await?
            .first()
            .and_then(|a| a.items.iter().map(|i| i.added).min());
        let outcome = self.tagger.reimport(Path::new(dir), release_id).await;
        self.bump();
        let mut out = ReimportedAlbum {
            path: dir.to_string(),
            release: None,
            review: None,
            to: None,
            problems: Vec::new(),
        };
        match outcome? {
            sift::Outcome::Imported {
                dir: to, release, ..
            } => {
                tracing::info!(from = dir, to = %to.display(), "re-imported an album");
                // Moved files are new to a scan; the album keeps the date it
                // first arrived, so it does not jump to the top of the list.
                let moved = to.to_string_lossy();
                self.refresh_in(&mut index, &[dir, &moved])?;
                if let Some(added) = added {
                    index.set_added(&to, added)?;
                }
                out.to = Some(to.to_string_lossy().into_owned());
                out.release = release.as_ref().map(ReleaseMatch::from);
            }
            sift::Outcome::Review {
                reason, candidates, ..
            } => {
                out.review = Some(reason);
                out.release = candidates.first().map(ReleaseMatch::from);
            }
        }
        Ok(out)
    }

    /// Set or clear tags on every file of the albums `query` matches, then
    /// re-file those the change moves. `changes` are beets' `field=value` and
    /// `field!`.
    pub async fn modify(
        &self,
        query: &[String],
        changes: &[String],
    ) -> anyhow::Result<(usize, Vec<AlbumMove>)> {
        let (stray, changes) =
            manage::split_modify_args(changes).map_err(|e| anyhow::anyhow!(e))?;
        if !stray.is_empty() {
            anyhow::bail!(
                "not a change: {}; changes are field=value or field!",
                stray.join(" ")
            );
        }
        if changes.is_empty() {
            anyhow::bail!("no changes given");
        }
        let mut index = self.write(&[]).await?;
        let report = manage::modify(
            &self.cfg,
            &mut index,
            &Query::parse(query)?,
            true,
            &changes,
            false,
        )
        .await?;
        self.bump();
        let mut moves: Vec<AlbumMove> = report
            .moved
            .into_iter()
            .map(|(from, to)| AlbumMove {
                from: from.to_string_lossy().into_owned(),
                to: Some(to.to_string_lossy().into_owned()),
                refused: None,
                files: 0,
            })
            .collect();
        moves.extend(report.left.into_iter().map(|(from, why)| AlbumMove {
            from: from.to_string_lossy().into_owned(),
            to: None,
            refused: Some(why),
            files: 0,
        }));
        tracing::info!(files = report.files.len(), query = ?query, "modified tags");
        Ok((report.files.len(), moves))
    }

    pub async fn refile(&self, query: &[String], apply: bool) -> anyhow::Result<Vec<AlbumMove>> {
        if !apply {
            if query.is_empty() {
                return Ok(self.overview().await?.plan.clone());
            }
            let albums = self.read(query).await?;
            return Ok(tokio::task::block_in_place(|| self.plan_of(&albums)));
        }
        let mut out = Vec::new();
        self.refile_each(query, &[], |m| {
            if m.to.is_some() || m.refused.is_some() {
                out.push(m);
            }
        })
        .await?;
        Ok(out)
    }

    /// Move each album `query` matches to where the rules file it, telling
    /// `done` about each as it goes: moved (`to`), left with the reason
    /// (`refused`), or already in place (neither). The index is brought up
    /// to date once, before the first; each album is planned again as it
    /// moves, so nothing acts on a plan older than that.
    pub async fn refile_each(
        &self,
        query: &[String],
        dirs: &[&str],
        mut done: impl FnMut(AlbumMove),
    ) -> anyhow::Result<()> {
        let mut index = self.write(dirs).await?;
        let albums = tokio::task::block_in_place(|| index.albums(&Query::parse(query)?))?;
        for album in albums {
            let from = album.dir.to_string_lossy().into_owned();
            match tokio::task::block_in_place(|| manage::plan_move(&self.cfg, &album)) {
                Plan::InPlace => done(AlbumMove {
                    from,
                    to: None,
                    refused: None,
                    files: 0,
                }),
                Plan::Refused(why) => done(AlbumMove {
                    from,
                    to: None,
                    refused: Some(why_left(&album, why)),
                    files: 0,
                }),
                Plan::Moves(moves) => {
                    let to = moves
                        .first()
                        .and_then(|m| m.to.parent())
                        .map(|p| p.to_string_lossy().into_owned());
                    let moved = manage::execute(&mut index, &album, &moves).await;
                    self.bump();
                    if let Err(e) = moved {
                        tracing::warn!(from, error = %e, "could not re-file an album");
                        done(AlbumMove {
                            from,
                            to: None,
                            refused: Some(format!("could not be moved: {e}")),
                            files: 0,
                        });
                        continue;
                    }
                    tracing::info!(from, to = ?to, "re-filed an album");
                    done(AlbumMove {
                        from,
                        to,
                        refused: None,
                        files: moves.len(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Re-file the album at `dir` after a change to it, answering where it
    /// went when it moved. One that cannot move keeps the change, and why
    /// is added to `problems`. The caller must not hold the writer.
    async fn settle(&self, dir: &str, problems: &mut Vec<String>) -> Option<String> {
        let mut to = None;
        let mut refused = None;
        let filed = self
            .refile_each(&by_path([dir]), &[dir], |m| {
                to = m.to;
                refused = m.refused;
            })
            .await;
        if let Some(why) = refused {
            problems.push(format!("Not re-filed: {why}"));
        }
        if let Err(e) = filed {
            tracing::warn!(album = dir, error = format!("{e:#}"), "not re-filed");
            problems.push(format!("not re-filed: {e:#}"));
        }
        to.filter(|to| to != dir)
    }

    /// Exactly what re-filing the album at `query` would do now: every file
    /// it would move, from and to, or why it would be left.
    pub async fn preview(&self, query: &[String]) -> anyhow::Result<Option<Preview>> {
        let Some(album) = self.read(query).await?.into_iter().next() else {
            return Ok(None);
        };
        Ok(Some(
            match tokio::task::block_in_place(|| manage::plan_move(&self.cfg, &album)) {
                Plan::InPlace => Preview::InPlace,
                Plan::Refused(why) => Preview::Refused(why_left(&album, why)),
                Plan::Moves(moves) => {
                    Preview::Moves(moves.into_iter().map(|m| (m.from, m.to)).collect())
                }
            },
        ))
    }

    /// The album at `dir`, when the index holds one there. Art is read and
    /// written only for these, so a path from a request reaches nothing
    /// else.
    pub async fn album_at(&self, dir: &str) -> anyhow::Result<Album> {
        let index = self.reader().await;
        tokio::task::block_in_place(|| index.albums_in([Path::new(dir)]))?
            .into_iter()
            .find(|a| a.dir == Path::new(dir))
            .ok_or_else(|| anyhow::anyhow!("{dir} is not an album in the library"))
    }

    /// The pictures embedded in each file of the album at `dir`, and the
    /// cover images beside them.
    pub async fn art(&self, dir: &str) -> anyhow::Result<AlbumArt> {
        let album = self.album_at(dir).await?;
        let paths: Vec<&Path> = album.items.iter().map(|i| i.track.path.as_path()).collect();
        let read = |path: &Path| {
            let (pictures, error) = if !art::inside(&self.cfg.directory, path) {
                (
                    Vec::new(),
                    Some("links outside the library; not read".into()),
                )
            } else {
                match sift::meta::pictures(path) {
                    Ok(p) => (p.into_iter().map(Picture::from).collect(), None),
                    Err(e) => (Vec::new(), Some(e.to_string())),
                }
            };
            FileArt {
                file: within(dir, path),
                pictures,
                error,
            }
        };
        Ok(tokio::task::block_in_place(|| AlbumArt {
            path: dir.to_string(),
            files: at_once(&paths, |p| read(p)),
            cover_files: art::cover_files(&self.cfg.directory, Path::new(dir))
                .iter()
                .map(|p| {
                    let bytes = art::read_cover(p).unwrap_or_default();
                    let size = art::dimensions(&bytes);
                    CoverFile {
                        name: file_name(p),
                        bytes: std::fs::metadata(p).map_or(0, |m| m.len()),
                        width: size.map(|(w, _)| w),
                        height: size.map(|(_, h)| h),
                    }
                })
                .collect(),
        }))
    }

    /// The image players show for the album at `dir`: its leading cover
    /// image, or else the front cover embedded in its first file. Also the
    /// file it came from, whose change means the image did.
    pub async fn cover(&self, dir: &str) -> anyhow::Result<Option<(Vec<u8>, PathBuf)>> {
        let album = self.album_at(dir).await?;
        let root = &self.cfg.directory;
        tokio::task::block_in_place(|| {
            if let Some(p) = art::cover_files(root, &album.dir).into_iter().next() {
                return Ok(Some((art::read_cover(&p)?, p)));
            }
            let mut files: Vec<&Path> =
                album.items.iter().map(|i| i.track.path.as_path()).collect();
            files.sort();
            Ok(files
                .into_iter()
                .filter(|p| art::inside(root, p))
                .find_map(|p| Some((sift::meta::embedded_cover(p)?, p.to_path_buf()))))
        })
    }

    /// Fetch an image from `url` and make it ready to write as album art.
    pub async fn fetch_art(&self, url: &str) -> anyhow::Result<Image> {
        let bytes = art::fetch(&self.http, url).await?;
        tokio::task::block_in_place(|| art::prepare(&bytes, &self.cfg))
    }

    /// `bytes`, uploaded, ready to write as album art.
    pub fn prepare_art(&self, bytes: &[u8]) -> anyhow::Result<Image> {
        tokio::task::block_in_place(|| art::prepare(bytes, &self.cfg))
    }

    /// Remove every picture embedded in the files of the albums at `dirs`;
    /// cover images beside them are left. Every file is checked writable
    /// before any is written. With `apply` false, says which files carry
    /// pictures and changes nothing.
    pub async fn remove_art(
        &self,
        dirs: &[String],
        apply: bool,
    ) -> anyhow::Result<Vec<ArtRemoved>> {
        let index = if apply {
            let dirs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            Some(self.write(&dirs).await?)
        } else {
            None
        };
        let mut out = Vec::new();
        let mut writes = Vec::new();
        for dir in dirs {
            self.album_at(dir).await?;
            let tracks = self.tracks(dir).await?;
            let mut files = Vec::new();
            all_inside(&self.cfg.directory, &tracks)?;
            let pictures =
                tokio::task::block_in_place(|| at_once(&tracks, |t| sift::meta::pictures(&t.path)));
            for (t, carries) in tracks.into_iter().zip(pictures) {
                let carries = carries.map_err(|e| anyhow::anyhow!("{}: {e}", t.path.display()))?;
                if carries.is_empty() {
                    continue;
                }
                files.push(within(dir, &t.path));
                if apply {
                    writable(&t.path)?;
                }
                writes.push(t.path);
            }
            out.push(ArtRemoved {
                path: dir.clone(),
                files,
                cover_files: art::cover_files(&self.cfg.directory, Path::new(dir))
                    .iter()
                    .map(|p| file_name(p))
                    .collect(),
                to: None,
                problems: Vec::new(),
            });
        }
        if !apply {
            return Ok(out);
        }
        for (i, path) in writes.iter().enumerate() {
            if let Err(e) = tokio::task::block_in_place(|| sift::meta::remove_pictures(path)) {
                self.bump();
                return Err(anyhow::Error::new(e).context(format!(
                    "removing the art from {}; {i} files before it are already without it",
                    path.display()
                )));
            }
        }
        self.bump();
        tracing::info!(
            albums = dirs.len(),
            files = writes.len(),
            "removed embedded art"
        );
        drop(index);
        for a in &mut out {
            a.to = self.settle(&a.path, &mut a.problems).await;
        }
        Ok(out)
    }

    /// Convert the WAV, AIFF and ALAC files of the album at `dir` to FLAC, as
    /// imports do: all of them, or if any would not convert, none. With
    /// `apply` false, says what would convert. With `reencode`, its FLACs are
    /// encoded again as well. The album keeps the date it was first added.
    pub async fn convert(
        &self,
        dir: &str,
        apply: bool,
        reencode: bool,
    ) -> anyhow::Result<Conversion> {
        if !apply {
            return Ok(self.conversion(dir, reencode).await?.0);
        }
        let mut index = self.writer.lock().await;
        // A swap a stop interrupted is put right before the album is read,
        // so the index sees each track once, under the name it ends with.
        let d = PathBuf::from(dir);
        tokio::task::spawn_blocking(move || crate::flac::recover(&d)).await?;
        self.refresh_in(&mut index, &[dir])?;
        let (mut out, paths) = self.conversion(dir, reencode).await?;
        if out.files.is_empty() || out.error.is_some() {
            return Ok(out);
        }
        let album = self.album_at(dir).await?;
        let added = album.items.iter().map(|i| i.added).min();
        for path in &paths {
            writable(path)?;
        }
        if let Err(e) = crate::flac::convert(&paths, |_| {}).await {
            tracing::warn!(
                album = dir,
                error = format!("{e:#}"),
                "not converted to FLAC"
            );
            out.error = Some(format!("no file was converted: {e:#}"));
            return Ok(out);
        }
        self.refresh_in(&mut index, &[dir])?;
        if let Some(added) = added {
            index.set_added(Path::new(dir), added)?;
        }
        self.bump();
        tracing::info!(album = dir, files = out.files.len(), "converted to FLAC");
        drop(index);
        out.to = self.settle(dir, &mut out.problems).await;
        Ok(out)
    }

    /// The tracks among an album's `tracks` held more than once. Reads the
    /// header of each such file.
    pub fn doubles(&self, dir: &str, tracks: &[sift::meta::Track]) -> Vec<Doubled> {
        tokio::task::block_in_place(|| {
            doubled(tracks)
                .into_iter()
                .map(|set| {
                    let sum = |t: &sift::meta::Track| crate::flac::md5(&t.path).ok().flatten();
                    let kept = sum(set[0]);
                    Doubled {
                        keep: within(dir, &set[0].path),
                        spare: set[1..]
                            .iter()
                            .map(|t| (within(dir, &t.path), kept.is_some() && sum(t) == kept))
                            .collect(),
                    }
                })
                .collect()
        })
    }

    /// Move `files` of the album at `dir` to the bin, then re-file it. Each
    /// must be a track the album holds twice, one file of which stays.
    /// Answers where the album went and what did not work.
    pub async fn bin_doubles(
        &self,
        dir: &str,
        files: &[String],
    ) -> anyhow::Result<(Option<String>, Vec<String>)> {
        let index = self.write(&[dir]).await?;
        let album = self.album_at(dir).await?;
        let mut going = Vec::new();
        for set in doubled(album.items.iter().map(|i| &i.track)) {
            let bin: Vec<_> = set
                .iter()
                .filter(|t| files.contains(&within(dir, &t.path)))
                .collect();
            anyhow::ensure!(
                bin.len() < set.len(),
                "that would bin every file of a track"
            );
            going.extend(bin.into_iter().map(|t| t.path.clone()));
        }
        anyhow::ensure!(
            !going.is_empty() && going.len() == files.len(),
            "its files have changed; open the album again"
        );
        let rel = Path::new(dir).strip_prefix(&self.cfg.directory)?;
        // Apart from the place binning the album itself would use.
        let bin = self.bin.join(".files").join(rel);
        for path in &going {
            let name = within(dir, path);
            let to = (0..)
                .map(|n| match n {
                    0 => bin.join(&name),
                    n => bin.join(n.to_string()).join(&name),
                })
                .find(|p| !p.exists())
                .expect("a free name");
            sift::paths::transfer(path, &to, true).await?;
            index.forget(path)?;
            tracing::info!(from = %path.display(), to = %to.display(), "binned a doubled file");
        }
        self.bump();
        drop(index);
        let mut problems = Vec::new();
        let to = self.settle(dir, &mut problems).await;
        Ok((to, problems))
    }

    /// The albums converted to FLAC after they were filed, within
    /// [`RECENT`]: those written since they were added whose first file was
    /// encoded here. Reads the header of one file of each album it considers.
    pub async fn converted(&self) -> anyhow::Result<HashSet<String>> {
        let all = self.all().await?;
        let since = chrono::Utc::now().timestamp() - RECENT;
        Ok(tokio::task::block_in_place(|| {
            all.iter()
                .filter(|a| {
                    a.items.first().is_some_and(|i| {
                        let written = i.mtime / 1_000_000_000;
                        i.track.format == "FLAC"
                            && written >= since
                            && written > i.added + 60
                            && crate::flac::encoded_here(&i.track.path)
                    })
                })
                .map(|a| a.dir.to_string_lossy().into_owned())
                .collect()
        }))
    }

    /// Those of `dirs` holding a WAV, AIFF or ALAC file, as the index has
    /// them: no file is read.
    pub async fn unconverted(&self, dirs: Vec<String>) -> anyhow::Result<Vec<String>> {
        let all = self.all().await?;
        let holding: HashSet<&Path> = all
            .iter()
            .filter(|a| {
                a.items
                    .iter()
                    .any(|i| matches!(i.track.format.as_str(), "WAV" | "AIFF" | "ALAC"))
            })
            .map(|a| a.dir.as_path())
            .collect();
        Ok(dirs
            .into_iter()
            .filter(|d| holding.contains(Path::new(d)))
            .collect())
    }

    /// What converting the album at `dir` would do, and the files it would
    /// convert.
    async fn conversion(
        &self,
        dir: &str,
        reencode: bool,
    ) -> anyhow::Result<(Conversion, Vec<PathBuf>)> {
        let album = self.album_at(dir).await?;
        let (paths, left) = self.convertible(dir, &album, reencode)?;
        let error = (!paths.is_empty() && !left.is_empty()).then(|| {
            format!(
                "FLAC cannot hold these exactly, and an album converts whole or not at all: {}",
                left.join(", ")
            )
        });
        let out = Conversion {
            path: dir.to_string(),
            files: paths.iter().map(|p| within(dir, p)).collect(),
            left,
            error,
            to: None,
            problems: Vec::new(),
        };
        Ok((out, paths))
    }

    /// The album's WAV, AIFF and ALAC files still on disk, split into those FLAC
    /// holds exactly, in order, and the rest, named within the album. With
    /// `reencode`, its FLACs too.
    fn convertible(
        &self,
        dir: &str,
        album: &Album,
        reencode: bool,
    ) -> anyhow::Result<(Vec<PathBuf>, Vec<String>)> {
        let mut paths: Vec<PathBuf> = tokio::task::block_in_place(|| {
            album
                .items
                .iter()
                .map(|i| i.track.path.clone())
                .filter(|p| {
                    crate::flac::source(p)
                        || reencode
                            && p.extension()
                                .is_some_and(|x| x.eq_ignore_ascii_case("flac"))
                })
                .collect()
        });
        paths.sort();
        let (mut convert, mut left) = (Vec::new(), Vec::new());
        for path in paths {
            anyhow::ensure!(
                art::inside(&self.cfg.directory, &path),
                "{} links outside the library; nothing was changed",
                path.display()
            );
            // The index can trail the disk; a file gone is not one left.
            if !path.exists() {
                continue;
            }
            if tokio::task::block_in_place(|| crate::flac::convertible(&path)) {
                convert.push(path);
            } else {
                left.push(within(dir, &path));
            }
        }
        Ok((convert, left))
    }

    /// Make `image` the art of the album at `dir`: the only picture
    /// embedded in each file, a cover image beside them, or both, as
    /// `target` says. Cover images already there go to the bin when a new
    /// one is written, so players show it, but only once the new art is in
    /// place: every file is read and checked writable first, then the new
    /// cover is written aside, the art embedded, the cover put in place,
    /// and the old ones binned. With `apply` false, says what would be
    /// written and changes nothing.
    pub async fn set_art(
        &self,
        dir: &str,
        image: &Image,
        target: Target,
        apply: bool,
    ) -> anyhow::Result<ArtSet> {
        if !target.embed && !target.file {
            anyhow::bail!("say where the art goes: embedded, a cover file, or both");
        }
        let index = if apply {
            Some(self.write(&[dir]).await?)
        } else {
            None
        };
        self.album_at(dir).await?;
        let root = &self.cfg.directory;
        let tracks = if target.embed {
            self.tracks(dir).await?
        } else {
            Vec::new()
        };
        // A preview refuses what applying would, before anything is written.
        all_inside(root, &tracks)?;
        let pictures = tokio::task::block_in_place(|| {
            at_once(&tracks, |t| sift::meta::pictures(&t.path).map(drop))
        });
        for (t, read) in tracks.iter().zip(pictures) {
            read.map_err(|e| {
                anyhow::anyhow!(
                    "{} cannot be read: {e}; nothing was changed",
                    t.path.display()
                )
            })?;
        }
        let covers = art::cover_files(root, Path::new(dir));
        let (binned, kept): (Vec<PathBuf>, Vec<PathBuf>) =
            covers.into_iter().partition(|_| target.file);
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let moves = binned
            .iter()
            .map(|p| Ok((p.clone(), art::binned_cover(root, &self.bin, p, at)?)))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let mut set = ArtSet {
            path: dir.to_string(),
            mime: image.mime.to_string(),
            width: image.width,
            height: image.height,
            bytes: image.bytes.len(),
            resized: image.resized,
            embedded: tracks.iter().map(|t| within(dir, &t.path)).collect(),
            cover_file: target.file.then(|| image.file_name().to_string()),
            binned: binned.iter().map(|p| file_name(p)).collect(),
            kept: kept.iter().map(|p| file_name(p)).collect(),
            to: None,
            problems: Vec::new(),
        };
        if !apply {
            return Ok(set);
        }
        for t in &tracks {
            writable(&t.path).map_err(|e| e.context("nothing was changed"))?;
        }
        let dest = Path::new(dir).join(image.file_name());
        let part = Path::new(dir).join(format!(".{}.part", image.file_name()));
        if target.file {
            tokio::fs::write(&part, &image.bytes).await.map_err(|e| {
                anyhow::anyhow!("the album folder cannot be written: {e}; nothing was changed")
            })?;
        }
        for (i, t) in tracks.iter().enumerate() {
            if let Err(e) =
                tokio::task::block_in_place(|| sift::meta::set_cover(&t.path, &image.bytes))
            {
                self.bump();
                if target.file {
                    let _ = tokio::fs::remove_file(&part).await;
                }
                return Err(anyhow::Error::new(e).context(format!(
                    "embedding the art in {}; {i} files before it already carry it, and the cover images are as they were",
                    t.path.display()
                )));
            }
        }
        if target.file
            && let Err(e) = art::put_cover(&part, &dest, &moves).await
        {
            self.bump();
            return Err(e.context("the art is embedded"));
        }
        if target.file {
            tokio::task::block_in_place(|| self.cover_written(dir, at as i64));
        }
        self.bump();
        tracing::info!(
            album = dir,
            embedded = set.embedded.len(),
            file = ?set.cover_file,
            binned = set.binned.len(),
            "set album art"
        );
        drop(index);
        set.to = self.settle(dir, &mut set.problems).await;
        Ok(set)
    }
}

/// `path` relative to the album at `dir`.
pub(crate) fn within(dir: &str, path: &Path) -> String {
    path.strip_prefix(dir)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// `read` of each of `files`, in their order. A read waits on the disk or the
/// share more than on the CPU, so eight go at once.
fn at_once<T: Sync, R: Send>(files: &[T], read: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let per = files.len().div_ceil(8).max(1);
    let read = &read;
    std::thread::scope(|scope| {
        let threads: Vec<_> = files
            .chunks(per)
            .map(|chunk| scope.spawn(move || chunk.iter().map(read).collect::<Vec<_>>()))
            .collect();
        let read = threads.into_iter().map(|t| t.join());
        read.flat_map(|r| r.unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
            .collect()
    })
}

fn all_inside(root: &Path, tracks: &[sift::meta::Track]) -> anyhow::Result<()> {
    for t in tracks {
        anyhow::ensure!(
            art::inside(root, &t.path),
            "{} links outside the library; nothing was changed",
            t.path.display()
        );
    }
    Ok(())
}

/// Refuses a file that cannot be opened for writing, before anything is
/// written.
fn writable(path: &Path) -> anyhow::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map(drop)
        .map_err(|e| anyhow::anyhow!("{} cannot be written: {e}", path.display()))
}

/// A release id from what was pasted: a MusicBrainz id, `discogs:<number>`,
/// or a link to a release on either site (any of its pages, any language).
/// Links to anything else, such as a release group or a Discogs master, are
/// refused; [`release_from`] takes a master.
pub fn release_id(s: &str) -> Option<String> {
    let s = s.trim();
    let discogs = |n: &str| {
        let digits = n.split('-').next().unwrap_or_default();
        (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| format!("discogs:{digits}"))
    };
    if let Some(n) = s.strip_prefix("discogs:") {
        return discogs(n).filter(|_| !n.contains('-'));
    }
    let uuid = |id: &str| {
        id.len() == 36
            && id.chars().enumerate().all(|(i, c)| {
                if [8, 13, 18, 23].contains(&i) {
                    c == '-'
                } else {
                    c.is_ascii_hexdigit()
                }
            })
    };
    if !s.contains('/') {
        return uuid(s).then(|| s.to_ascii_lowercase());
    }
    let path = s.split(['?', '#']).next().unwrap_or(s);
    let mut segments = path.split('/');
    let on_discogs = segments
        .clone()
        .take(3)
        .any(|seg| seg.to_ascii_lowercase().ends_with("discogs.com"));
    segments.find(|seg| *seg == "release")?;
    let id = segments.next()?;
    if on_discogs {
        discogs(id)
    } else {
        uuid(id).then(|| id.to_ascii_lowercase())
    }
}

/// The number of the Discogs master release `s` links to.
pub(crate) fn discogs_master(s: &str) -> Option<u64> {
    let path = s.trim().split(['?', '#']).next()?;
    let mut segments = path.split('/');
    segments
        .clone()
        .take(3)
        .any(|seg| seg.to_ascii_lowercase().ends_with("discogs.com"))
        .then_some(())?;
    segments.find(|seg| *seg == "master")?;
    segments.next()?.split('-').next()?.parse().ok()
}

/// How many of a Discogs master's pressings are compared; each is a request
/// to a service that allows about one a second.
const PRESSINGS: usize = 20;

/// The release named by what was pasted for the files in `dir`: an id or
/// link [`release_id`] takes, or a Discogs master, for which it is the
/// pressing closest to the files.
pub async fn release_from(
    tagger: &sift::Importer,
    dir: &Path,
    pasted: &str,
) -> anyhow::Result<String> {
    if let Some(id) = release_id(pasted) {
        return Ok(id);
    }
    let Some(master) = discogs_master(pasted) else {
        anyhow::bail!("{pasted:?} is not a MusicBrainz or Discogs release id or link");
    };
    let Some(discogs) = &tagger.cfg.discogs else {
        anyhow::bail!("Discogs is not enabled; it needs DISCOGS_TOKEN set");
    };
    #[derive(serde::Deserialize)]
    struct Versions {
        versions: Vec<Version>,
    }
    #[derive(serde::Deserialize)]
    struct Version {
        id: u64,
    }
    // sift's client keeps the pace Discogs allows but offers no masters, so
    // this one request backs off on its own when it is refused for going
    // too fast.
    let http = reqwest::Client::new();
    let mut attempt = 0;
    let found: Versions = loop {
        attempt += 1;
        let resp = http
            .get(format!(
                "https://api.discogs.com/masters/{master}/versions?per_page={PRESSINGS}"
            ))
            .header(
                reqwest::header::USER_AGENT,
                concat!(
                    "seanced/",
                    env!("CARGO_PKG_VERSION"),
                    " +https://github.com/radiosilence/seanced"
                ),
            )
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Discogs token={}", discogs.token),
            )
            .timeout(std::time::Duration::from_secs(30))
            .send()
            .await?;
        let status = resp.status();
        if attempt < 5
            && (status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
        {
            let wait = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()?.trim().parse().ok())
                .unwrap_or(2u64 << attempt);
            tokio::time::sleep(std::time::Duration::from_secs(wait.min(30))).await;
            continue;
        }
        break resp.error_for_status()?.json().await?;
    };
    let mut best: Option<sift::Candidate> = None;
    for v in found.versions {
        let id = format!("discogs:{}", v.id);
        match tagger.compare(dir, &id).await {
            // A release without a tracklist has nothing to tag from.
            Ok(c) if c.release.tracks == 0 => {}
            Ok(c) => {
                if best
                    .as_ref()
                    .is_none_or(|b| c.release.distance < b.distance)
                {
                    best = Some(c.release);
                }
            }
            // A pressing Discogs no longer serves cannot be the one meant.
            Err(sift::ImportError::Discogs(sift::discogs::DiscogsError::Http(e)))
                if e.status() == Some(reqwest::StatusCode::NOT_FOUND) => {}
            // Any other failure may be the closest pressing's; choosing among
            // the rest could apply the wrong one.
            Err(e) => {
                return Err(anyhow::Error::new(e).context(format!(
                    "pressing {id} of that master could not be compared"
                )));
            }
        }
    }
    let Some(best) = best else {
        anyhow::bail!("Discogs lists no pressing of that master with a tracklist");
    };
    // A master names an album, not these files: a pressing is taken only
    // when it fits them as closely as an import would take one on its own.
    if best.distance > tagger.cfg.strong_threshold || best.missing > 0 || best.extra > 0 {
        anyhow::bail!(
            "no pressing of that master fits these files closely; the closest, {}, is distance {:.3} with {} tracks missing and {} files unmatched. Paste its release link to use it anyway",
            release_link(&best.id).1,
            best.distance,
            best.missing,
            best.extra
        );
    }
    Ok(best.id)
}

/// Where a release id is shown on its own site, with the site's name.
pub fn release_link(id: &str) -> (&'static str, String) {
    match id.strip_prefix("discogs:") {
        Some(n) => ("Discogs", format!("https://www.discogs.com/release/{n}")),
        None => (
            "MusicBrainz",
            format!("https://musicbrainz.org/release/{id}"),
        ),
    }
}

/// `albums` in the order `query` sorts them, as sift's own queries order
/// them: numbers by value, anything else as lowercase text, a missing value
/// first.
fn sorted<'a>(albums: Vec<&'a Album>, query: &Query) -> Vec<&'a Album> {
    struct Key {
        number: Option<f64>,
        text: Option<String>,
    }
    fn key(v: Option<Value>) -> Key {
        match v {
            Some(Value::Number(n)) => Key {
                number: Some(n),
                text: Some(if n.fract() == 0.0 {
                    format!("{n:.0}")
                } else {
                    n.to_string()
                }),
            },
            Some(Value::Text(t)) => Key {
                number: None,
                text: Some(t.to_lowercase()),
            },
            None => Key {
                number: None,
                text: None,
            },
        }
    }
    fn cmp(a: &Key, b: &Key) -> std::cmp::Ordering {
        match (a.number, b.number, &a.text, &b.text) {
            (Some(x), Some(y), _, _) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
            (_, _, Some(x), Some(y)) => x.cmp(y),
            _ => a.text.is_some().cmp(&b.text.is_some()),
        }
    }
    let keys: Vec<(String, bool)> = if query.sort.is_empty() {
        ["albumartist", "album", "disc", "track"]
            .map(|f| (f.to_string(), true))
            .into()
    } else {
        query.sort.clone()
    };
    let mut keyed: Vec<(Vec<Key>, &Album)> = albums
        .into_iter()
        .map(|a| (keys.iter().map(|(f, _)| key(a.field(f))).collect(), a))
        .collect();
    keyed.sort_by(|(a, _), (b, _)| {
        a.iter()
            .zip(b)
            .zip(&keys)
            .map(|((a, b), (_, asc))| {
                let o = cmp(a, b);
                if *asc { o } else { o.reverse() }
            })
            .find(|o| o.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    keyed.into_iter().map(|(_, a)| a).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album(dir: &str, artist: Option<&str>, title: &str, added: i64) -> Album {
        Album {
            dir: PathBuf::from(dir),
            items: vec![sift::library::Item {
                track: sift::meta::Track {
                    path: PathBuf::from(format!("{dir}/01.flac")),
                    album: Some(title.into()),
                    album_artist: artist.map(String::from),
                    ..Default::default()
                },
                size: 1,
                mtime: 0,
                added,
            }],
        }
    }

    #[test]
    fn albums_that_no_tag_names_are_not_copies() {
        let held_twice = |artist, title, song: &str| {
            let albums = ["One", "Another"].map(|dir| {
                let mut copy = album(dir, artist, title, 0);
                let track = &mut copy.items[0].track;
                track.title = Some(song.into());
                track.duration = std::time::Duration::from_secs(60);
                copy
            });
            !copies(&sift::Config::default(), &albums).is_empty()
        };
        assert!(!held_twice(Some("Artist"), "", ""));
        assert!(!held_twice(Some("Artist"), " ", " "));
        assert!(!held_twice(None, "Album", "Song"), "no artist");
        assert!(held_twice(Some("Artist"), "", "Song"));
        assert!(held_twice(Some("Artist"), "Album", "Song"));
    }

    fn order(albums: &[Album], terms: &[&str]) -> Vec<String> {
        let query = Query::parse(terms).unwrap();
        sorted(
            albums.iter().filter(|a| query.matches_album(a)).collect(),
            &query,
        )
        .iter()
        .map(|a| a.dir.to_string_lossy().into_owned())
        .collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_changed_album_is_indexed_without_a_walk_of_the_library() {
        let tmp = std::env::temp_dir().join(format!("slsk-changed-in-{}", uuid::Uuid::new_v4()));
        let root = tmp.join("music");
        std::fs::create_dir_all(&root).unwrap();
        let file = |dir: &str| {
            let dir = root.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let flac = include_bytes!("../tests/fixtures/silence.flac");
            std::fs::write(dir.join("01.flac"), flac).unwrap();
        };
        let cfg = sift::Config {
            directory: root.clone(),
            ..Default::default()
        };
        let library = Arc::new(
            Library::open(
                &tmp.join("library.db"),
                Arc::new(sift::Importer::new(cfg)),
                tmp.join("music-bin"),
            )
            .unwrap(),
        );
        let indexed = async |want: &[&str]| {
            tokio::time::timeout(std::time::Duration::from_secs(20), async {
                loop {
                    let held: BTreeSet<PathBuf> = library
                        .read(&[])
                        .await
                        .unwrap()
                        .into_iter()
                        .map(|a| a.dir.strip_prefix(&root).unwrap().to_path_buf())
                        .collect();
                    if want.iter().all(|d| held.contains(Path::new(d))) {
                        return held.len();
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("indexed")
        };

        file("Artist/First");
        let following = tokio::spawn({
            let library = library.clone();
            async move { library.follow().await }
        });
        assert_eq!(indexed(&["Artist/First"]).await, 1);

        file("Artist/Unannounced");
        file("Artist/Filed");
        library.changed_in(&root.join("Artist/Filed"));
        assert_eq!(indexed(&["Artist/Filed"]).await, 2, "only the album named");

        file("Artist/Set/CD1");
        file("Artist/Set/CD2");
        file("Artist/Sides/A");
        file("Artist/Sides/B");
        let under = async |dir: &str, files| library.filed_under(root.join(dir), files).await;
        assert_eq!(under("Artist/Filed", 1).await, root.join("Artist/Filed"));
        assert_eq!(under("Artist/Set/CD1", 2).await, root.join("Artist/Set"));
        assert_eq!(under("Artist/Sides/A", 2).await, root, "files elsewhere");
        library.changed_in(&root.join("Artist/Set"));
        assert_eq!(indexed(&["Artist/Set/CD1", "Artist/Set/CD2"]).await, 4);

        library.changed();
        assert_eq!(indexed(&["Artist/Unannounced"]).await, 7);
        following.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_write_whose_request_is_dropped_still_finishes() {
        let tmp = std::env::temp_dir().join(format!("slsk-detached-{}", uuid::Uuid::new_v4()));
        let root = tmp.join("music");
        let dir = root.join("Artist").join("Album");
        std::fs::create_dir_all(&dir).unwrap();
        let flac = include_bytes!("../tests/fixtures/silence.flac");
        let files: Vec<PathBuf> = (1..=7).map(|n| dir.join(format!("{n:02}.flac"))).collect();
        for f in &files {
            std::fs::write(f, flac).unwrap();
        }
        let cfg = sift::Config {
            directory: root.clone(),
            ..Default::default()
        };
        let library = Arc::new(
            Library::open(
                &tmp.join("library.db"),
                Arc::new(sift::Importer::new(cfg)),
                tmp.join("music-bin"),
            )
            .unwrap(),
        );
        let image = library
            .prepare_art(include_bytes!("../tests/fixtures/cover.png"))
            .unwrap();
        let dir = dir.to_string_lossy().into_owned();

        // Held so the write is under way, waiting on the index, when its
        // request goes away.
        let held = library.writer.lock().await;
        let (done, mut outcome) = tokio::sync::oneshot::channel();
        let request = library.detached("set album art", move |l| async move {
            let set = l
                .set_art(
                    &dir,
                    &image,
                    Target {
                        embed: true,
                        file: false,
                    },
                    true,
                )
                .await
                .map(drop);
            let _ = done.send(set.as_ref().map_err(|e| format!("{e:#}")).cloned());
            set
        });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), request)
                .await
                .is_err(),
            "the write finished while the index was held"
        );
        drop(held);
        // As the process does before it stops.
        library.drain().await;
        outcome.try_recv().unwrap().expect("the write failed");

        for f in &files {
            assert_eq!(
                sift::meta::pictures(f).unwrap().len(),
                1,
                "{} has no art",
                f.display()
            );
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn tracks_held_twice_are_binned_and_the_album_refiled() {
        use lofty::tag::{Accessor, Tag, TagExt, TagType};
        let tmp = std::env::temp_dir().join(format!("slsk-doubles-{}", uuid::Uuid::new_v4()));
        let root = tmp.join("music");
        let dir = root.join("Burial").join("Untrue [ALAC]");
        std::fs::create_dir_all(&dir).unwrap();
        for (file, n, title, frames) in [
            ("0001.wav", 1, "Archangel", 20_000),
            ("01.wav", 1, "Archangel", 20_000),
            ("02.wav", 2, "Near Dark", 10_000),
        ] {
            let wav = dir.join(file);
            crate::flac::tests::wav(&wav, 16, 2, frames);
            let mut tag = Tag::new(TagType::Id3v2);
            tag.set_artist("Burial".into());
            tag.set_album("Untrue".into());
            tag.set_title(title.into());
            tag.set_track(n);
            tag.save_to_path(&wav, lofty::config::WriteOptions::default())
                .unwrap();
        }
        let library = Library::open(
            &tmp.join("library.db"),
            Arc::new(sift::Importer::new(sift::Config {
                directory: root.clone(),
                path_default: "%artist%/%album% '['%codec%']'/$num(%tracknumber%,2)".into(),
                ..Default::default()
            })),
            tmp.join("music-bin"),
        )
        .unwrap();
        let path = dir.to_string_lossy().into_owned();
        let done = library.convert(&path, true, false).await.unwrap();
        assert_eq!((done.files.len(), &done.to), (3, &None));
        assert!(
            done.problems[0].contains("1 track is here more than once"),
            "{:?}",
            done.problems
        );
        let tracks = library.tracks(&path).await.unwrap();
        let sets = library.doubles(&path, &tracks);
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].keep, "0001.flac");
        assert_eq!(sets[0].spare, [("01.flac".to_string(), true)]);

        let both = ["0001.flac".to_string(), "01.flac".to_string()];
        assert!(library.bin_doubles(&path, &both).await.is_err());
        assert!(
            library
                .bin_doubles(&path, &["02.flac".to_string()])
                .await
                .is_err()
        );
        assert!(dir.join("02.flac").exists());

        let (to, problems) = library.bin_doubles(&path, &both[1..]).await.unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        let to = PathBuf::from(to.unwrap());
        assert_eq!(to, root.join("Burial").join("Untrue [FLAC]"));
        assert!(to.join("01.flac").exists() && to.join("02.flac").exists());
        assert!(
            tmp.join("music-bin/.files/Burial/Untrue [ALAC]/01.flac")
                .exists()
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn an_edit_fills_in_the_totals_an_album_lacks() {
        let track = |n| sift::meta::Track {
            path: format!("/m/a/{n}.flac").into(),
            track: Some(n),
            ..Default::default()
        };
        let tracks = [track(1), track(2)];
        assert!(TagEdits::default().with_totals(&tracks).is_empty());
        let edits = TagEdits {
            tracks: vec![(
                "/m/a/2.flac".into(),
                vec![("disc".into(), Some("2".into()))],
            )],
            ..Default::default()
        }
        .with_totals(&tracks);
        let after = tracks.map(|mut t| {
            t.apply(&edits.for_file(&t.path));
            (t.disc, t.disc_total, t.track_total)
        });
        assert_eq!(
            after,
            [(Some(1), Some(2), Some(2)), (Some(2), Some(2), Some(2))]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_album_converts_to_flac_and_keeps_its_date() {
        use lofty::file::TaggedFileExt;
        use lofty::tag::{Accessor, Tag, TagExt, TagType};
        let tmp = std::env::temp_dir().join(format!("slsk-convert-{}", uuid::Uuid::new_v4()));
        let root = tmp.join("music");
        let dir = root.join("Burial").join("Untrue");
        std::fs::create_dir_all(&dir).unwrap();
        for (n, title) in [(1, "Archangel"), (2, "Near Dark")] {
            let wav = dir.join(format!("{n:02}.wav"));
            crate::flac::tests::wav(&wav, 16, 2, 20_000);
            let mut tag = Tag::new(TagType::Id3v2);
            tag.set_artist("Burial".into());
            tag.set_album("Untrue".into());
            tag.set_title(title.into());
            tag.set_track(n);
            tag.save_to_path(&wav, lofty::config::WriteOptions::default())
                .unwrap();
        }
        let cfg = sift::Config {
            directory: root.clone(),
            path_default: "%artist%/%album% '['%codec%']'/$num(%tracknumber%,2)".into(),
            ..Default::default()
        };
        let library = Library::open(
            &tmp.join("library.db"),
            Arc::new(sift::Importer::new(cfg)),
            tmp.join("music-bin"),
        )
        .unwrap();
        let path = dir.to_string_lossy().into_owned();
        library
            .write(&[])
            .await
            .unwrap()
            .set_added(&dir, 1234)
            .unwrap();

        let float = dir.join("03.wav");
        crate::flac::tests::float_wav(&float);
        library.rescan().await.unwrap();
        let held = library.convert(&path, true, false).await.unwrap();
        assert_eq!(held.left, ["03.wav"], "FLAC cannot hold floats");
        assert!(held.error.is_some());
        assert!(dir.join("01.wav").exists(), "an album converts whole");
        std::fs::remove_file(&float).unwrap();
        library.rescan().await.unwrap();

        let preview = library.convert(&path, false, false).await.unwrap();
        assert_eq!(preview.files, ["01.wav", "02.wav"]);
        let untouched = root.join("Elsewhere").to_string_lossy().into_owned();
        assert_eq!(
            library
                .unconverted(vec![path.clone(), untouched])
                .await
                .unwrap(),
            [path.as_str()]
        );
        assert!(preview.error.is_none());
        assert!(dir.join("01.wav").exists(), "a preview changes nothing");

        // A stop left 02 set aside mid-swap.
        std::fs::rename(dir.join("02.wav"), dir.join(".02.wav.converted")).unwrap();
        library.rescan().await.unwrap();
        let done = library.convert(&path, true, false).await.unwrap();
        assert!(done.error.is_none(), "{:?}", done.error);
        assert!(done.problems.is_empty(), "{:?}", done.problems);
        let dir = root.join("Burial").join("Untrue [FLAC]");
        let path = dir.to_string_lossy().into_owned();
        assert_eq!(done.to.as_ref(), Some(&path), "re-filed by its new format");
        assert!(
            library
                .unconverted(vec![path.clone()])
                .await
                .unwrap()
                .is_empty()
        );
        let again = library.convert(&path, true, false).await.unwrap();
        assert!(again.files.is_empty(), "a FLAC is left alone");
        assert!(library.converted().await.unwrap().contains(&path));
        let listed = library.albums(&[]).await.unwrap();
        assert!(listed[0].changed > listed[0].added);
        let again = library.convert(&path, true, true).await.unwrap();
        assert_eq!(again.files, ["01.flac", "02.flac"]);
        assert!(again.error.is_none(), "{:?}", again.error);
        for n in ["01", "02"] {
            assert!(!dir.join(format!("{n}.wav")).exists());
            let flac = lofty::read_from_path(dir.join(format!("{n}.flac"))).unwrap();
            assert_eq!(
                flac.primary_tag().unwrap().album().as_deref(),
                Some("Untrue")
            );
        }
        let album = library.album_at(&path).await.unwrap();
        let mut indexed: Vec<String> = album
            .items
            .iter()
            .map(|i| file_name(&i.track.path))
            .collect();
        indexed.sort();
        assert_eq!(indexed, ["01.flac", "02.flac"]);
        assert!(album.items.iter().all(|i| i.added == 1234), "kept its date");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn listings_sort_as_sift_does() {
        let albums = [
            album("/m/b", Some("beta"), "One", 10),
            album("/m/a", Some("Alpha"), "Two", 10),
            album("/m/none", None, "Three", 10),
            album("/m/new", Some("zeta"), "Four", 20),
        ];
        // Newest import first, then artist as lowercase text, missing first.
        assert_eq!(
            order(&albums, &["added-", "albumartist+", "album+"]),
            ["/m/new", "/m/none", "/m/a", "/m/b"]
        );
        assert_eq!(order(&albums, &["alpha"]), ["/m/a"]);
        assert_eq!(order(&albums, &[]), ["/m/none", "/m/a", "/m/b", "/m/new"]);
    }
}
