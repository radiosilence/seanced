//! The albums the page lists and has open, worked out beside it and kept until the library changes.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher as _};
use std::sync::Arc;

use axum::response::Result;

use super::change::Change;
use super::filter::Filter;
use super::key;
use crate::art::AlbumArt;
use crate::library::{Doubled, LibraryAlbum, Overview, by_path};
use crate::live::{Topic, Watched};
use crate::web::{UiState, field, pieces};

/// What the whole library says about one album beyond its tags.
#[derive(Clone, Hash)]
pub(in crate::web) struct Marks {
    /// Held more than once: the copy kept, and for a spare, why it is one.
    pub(in crate::web) dup: Option<Dup>,
    /// Not where the rules file it: what would change, and where it would go
    /// or why it cannot.
    refile: Option<(Change, Result<String, String>)>,
}

#[derive(Clone, Hash)]
pub(in crate::web) struct Dup {
    pub(in crate::web) keep: String,
    /// Why this copy is spare; none for the copy kept.
    pub(in crate::web) spare: Option<String>,
}

fn marks(o: &Overview, root: &str) -> HashMap<String, Marks> {
    fn at<'a>(out: &'a mut HashMap<String, Marks>, p: &str) -> &'a mut Marks {
        out.entry(p.to_string()).or_insert(Marks {
            dup: None,
            refile: None,
        })
    }
    let mut out = HashMap::new();
    for d in &o.duplicates {
        at(&mut out, &d.keep.path).dup = Some(Dup {
            keep: d.keep.path.clone(),
            spare: None,
        });
        for s in &d.spares {
            at(&mut out, &s.album.path).dup = Some(Dup {
                keep: d.keep.path.clone(),
                spare: Some(s.reason.clone()),
            });
        }
    }
    for m in &o.plan {
        at(&mut out, &m.from).refile = Some((
            Change::of(m),
            m.to.clone().ok_or_else(|| {
                let why = m.refused.as_deref().unwrap_or("the rules cannot file it");
                why.replace(&format!("{root}/"), "")
            }),
        ));
    }
    out
}

#[derive(Hash)]
pub(in crate::web) struct Row {
    pub(in crate::web) album: LibraryAlbum,
    pub(in crate::web) marks: Option<Marks>,
    /// When its art last changed.
    pub(in crate::web) art: i64,
    /// The album's other copies, in a list of those.
    pub(in crate::web) others: Vec<String>,
    /// The first of its copies.
    pub(in crate::web) leads: bool,
}

impl Row {
    pub(in crate::web) fn spare(&self) -> Option<&str> {
        self.marks.as_ref()?.dup.as_ref()?.spare.as_deref()
    }
    pub(in crate::web) fn kept(&self) -> bool {
        self.marks
            .as_ref()
            .and_then(|m| m.dup.as_ref())
            .is_some_and(|d| d.spare.is_none())
    }
    pub(in crate::web) fn refile(&self) -> Option<&(Change, Result<String, String>)> {
        self.marks.as_ref()?.refile.as_ref()
    }
}

/// What the page shows of the library, kept until the library changes: an
/// open page is drawn again several times a second while anything downloads,
/// and a list is seconds to work out at worst, a detail every file of an album
/// read. While a run goes over the library, each stays as the run found it, so
/// neither the rows nor what is ticked in them moves underneath the person.
#[derive(Clone, Default)]
pub(in crate::web) struct Shelf(Arc<Watched<Shelved>>);

#[derive(Default)]
struct Shelved {
    /// The last lists shown, the latest last.
    lists: Vec<(ListKey, ShownOf, Result<Arc<Listed>, String>)>,
    /// The lists being worked out.
    listing: HashSet<ListKey>,
    files: HashMap<String, (FilesAt, Result<Arc<Files>, String>)>,
    /// The albums whose files are being read.
    opening: HashSet<String>,
    art: HashMap<String, (FilesAt, Arc<Art>)>,
    /// The albums whose art is being read.
    reading: HashSet<String>,
}

/// A filter, and the time it admits imports since, which moves with the day.
type ListKey = (Filter, Option<i64>);

/// See [`LibraryRun::shown_of`](super::runs::LibraryRun::shown_of).
type ShownOf = (u64, u64, u64);

/// The same, and what the album's folder held: a cover or a tag changed by
/// another program is not in the index.
type FilesAt = (ShownOf, u64);

/// Lists kept: one a page, for a few pages open at once.
const LISTS: usize = 8;

/// How long a page waits for its list before it is drawn without, or with the
/// one before: most are ready well within it.
const LIST_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// How long a page waits for an album's files before it shows what the index
/// says of them: a long album is seconds to read from a disk, a short one none.
const FILES_WAIT: std::time::Duration = std::time::Duration::from_millis(150);

/// The albums a filter admits.
pub(in crate::web) struct Listed {
    pub(in crate::web) rows: Vec<Row>,
    /// How many of them are in each piece of the list, the head first.
    cut: Vec<usize>,
    /// Spare copies among them.
    pub(in crate::web) spares: usize,
    /// Another once anything in a row is, or a row is in another piece.
    pub(in crate::web) version: u64,
}

impl Listed {
    /// `was` is the list before.
    fn of(rows: Vec<Row>, was: Option<&Self>) -> Self {
        let was = was.into_iter().flat_map(|was| was.pieces().enumerate());
        let was = was.flat_map(|(n, piece)| piece.iter().map(move |r| (r.album.path.as_str(), n)));
        let cut = pieces::cut(rows.iter().map(|r| r.album.path.as_str()), &was.collect());
        let mut version = DefaultHasher::new();
        (&rows, &cut).hash(&mut version);
        Self {
            cut,
            spares: rows.iter().filter(|r| r.spare().is_some()).count(),
            rows,
            version: version.finish(),
        }
    }

    /// The rows of each piece of the list, the head first.
    pub(in crate::web) fn pieces(&self) -> impl Iterator<Item = &[Row]> {
        let mut rest = self.rows.as_slice();
        self.cut.iter().map(move |&rows| {
            let (piece, others) = rest.split_at(rows);
            rest = others;
            piece
        })
    }
}

/// What an open album's files hold.
pub(in crate::web) struct Files {
    pub(in crate::web) tracks: Vec<sift::meta::Track>,
    pub(in crate::web) doubles: Vec<Doubled>,
    /// What was in the folder as one word. What was asked for of the album is
    /// closed when it changes, since a form filled from the old tags would
    /// write them back.
    pub(in crate::web) version: String,
    /// Whether the files have been read. Until then these are the tags that the
    /// index has, which are not all of them, and no track is known to be twice.
    pub(in crate::web) read: bool,
}

/// An album's art, and which its cover is, when it has one.
pub(in crate::web) struct Art {
    pub(in crate::web) art: Result<AlbumArt, String>,
    pub(in crate::web) cover: Option<String>,
}

/// What the folder at `path` holds, as one number that differs once a file in
/// it is added, removed or written.
pub(in crate::web) async fn folder(path: &str) -> u64 {
    stamp(path, true).await
}

/// The same of the files directly in it. Other albums may be beneath it, and
/// beneath the root all of them are.
pub(in crate::web) async fn files(path: &str) -> u64 {
    stamp(path, false).await
}

async fn stamp(path: &str, deep: bool) -> u64 {
    fn read(
        dir: &std::path::Path,
        deep: bool,
        found: &mut Vec<(std::path::PathBuf, u64, Option<std::time::SystemTime>)>,
    ) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            match entry.metadata() {
                Ok(m) if m.is_dir() => {
                    if deep {
                        read(&entry.path(), deep, found);
                    }
                }
                Ok(m) => found.push((entry.path(), m.len(), m.modified().ok())),
                Err(_) => {}
            }
        }
    }
    let path = std::path::PathBuf::from(path);
    let mut found = Vec::new();
    let found = tokio::task::spawn_blocking(move || {
        read(&path, deep, &mut found);
        found.sort();
        found
    });
    let mut hasher = DefaultHasher::new();
    found.await.unwrap_or_default().hash(&mut hasher);
    hasher.finish()
}

/// The album's cover as one word, when it has one: another once the file it
/// comes from is, so a browser keeps the cover until the art changes. The
/// file is the one [`crate::library::Library::cover`] serves: the leading
/// cover image, or else the first file with a picture embedded.
fn cover_version(art: &AlbumArt) -> Option<String> {
    let source = match art.cover_files.first() {
        Some(c) => std::path::Path::new(&art.path).join(&c.name),
        None => {
            let mut with: Vec<&str> = art
                .files
                .iter()
                .filter(|f| !f.pictures.is_empty())
                .map(|f| f.file.as_str())
                .collect();
            with.sort();
            std::path::Path::new(&art.path).join(with.first()?)
        }
    };
    let meta = std::fs::metadata(&source).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(key(&format!(
        "{}:{}:{modified}",
        source.display(),
        meta.len()
    )))
}

impl Shelf {
    /// What the library is shown as of, and whether a run is going over it.
    fn shown_of(s: &UiState) -> (ShownOf, bool) {
        let run = &s.runs.queue.lock().run;
        (run.shown_of(&s.app.library), run.running)
    }

    /// The list for `filter`, or none while it is worked out for the first
    /// time. The one before stands while another is, and the page is drawn
    /// again once there is one.
    pub(in crate::web) async fn list(
        s: &UiState,
        filter: &Filter,
    ) -> Option<Result<Arc<Listed>, String>> {
        let since = filter.since_secs(chrono::Local::now());
        if filter.since == "date" && since.is_none() {
            return Some(Err("Pick the date to list imports since.".into()));
        }
        let key = (filter.clone(), since);
        let (at, _) = Self::shown_of(s);
        let kept = |s: &UiState| {
            let shelf = s.shelf.0.lock();
            let mut lists = shelf.lists.iter();
            lists
                .find(|(k, _, _)| *k == key)
                .map(|(_, a, list)| (*a, list.clone()))
        };
        if let Some((a, list)) = kept(s)
            && a == at
        {
            return Some(list);
        }
        if s.shelf.0.lock().listing.insert(key.clone()) {
            let was = kept(s).and_then(|(_, list)| list.ok());
            let work = tokio::spawn({
                let (s, key) = (s.clone(), key.clone());
                async move {
                    let list = listing(&s, &key.0).await;
                    let list = list.map_err(|e| format!("{e:#}"));
                    let list = list.map(|rows| Arc::new(Listed::of(rows, was.as_deref())));
                    s.shelf.0.write(|shelf| {
                        shelf.listing.remove(&key);
                        shelf.lists.retain(|(k, _, _)| *k != key);
                        if shelf.lists.len() == LISTS {
                            let _ = shelf.lists.remove(0);
                        }
                        shelf.lists.push((key, at, list));
                        [Topic::Library]
                    });
                }
            });
            let _ = tokio::time::timeout(LIST_WAIT, work).await;
        }
        kept(s).map(|(_, list)| list)
    }

    /// The album's files and their tags. Every file is read for them, so those
    /// of an album that takes a while are what the index has at first, and the
    /// page is drawn again once they have been read.
    pub(in crate::web) async fn files(s: &UiState, path: &str) -> Result<Arc<Files>, String> {
        let at = (Self::shown_of(s), folder(path).await);
        let kept = |s: &UiState, holds: &dyn Fn(FilesAt) -> bool| {
            let shelf = s.shelf.0.lock();
            let kept = shelf.files.get(path);
            kept.filter(|(a, _)| holds(*a))
                .map(|(_, files)| files.clone())
        };
        let stands = |a| Self::stands(a, at);
        if let Some(files) = kept(s, &stands) {
            return files;
        }
        if s.shelf.0.lock().opening.insert(path.to_string()) {
            let work = tokio::spawn({
                let (s, path) = (s.clone(), path.to_string());
                async move {
                    let library = &s.app.library;
                    let files = library.tracks(&path).await.map(|tracks| {
                        Arc::new(Files {
                            doubles: library.doubles(&path, &tracks),
                            version: at.1.to_string(),
                            read: true,
                            tracks,
                        })
                    });
                    let files = files.map_err(|e| format!("{e:#}"));
                    s.shelf.0.write(|shelf| {
                        shelf.opening.remove(&path);
                        shelf.files.retain(|_, (a, _)| a.0 == at.0.0);
                        shelf.files.insert(path, ((at.0.0, at.1), files));
                        [Topic::Library]
                    });
                }
            });
            let _ = tokio::time::timeout(FILES_WAIT, work).await;
            if let Some(files) = kept(s, &stands) {
                return files;
            }
        }
        // Something else in the library changed, so these are what they were.
        if let Some(files) = kept(s, &|a| a.1 == at.1) {
            return files;
        }
        Self::indexed(s, path, at.1).await
    }

    /// What the index has of the album's files, which held `folder`.
    pub(in crate::web) async fn indexed(
        s: &UiState,
        path: &str,
        folder: u64,
    ) -> Result<Arc<Files>, String> {
        let album = s.app.library.album_at(path).await;
        let album = album.map_err(|e| format!("{e:#}"))?;
        let mut tracks: Vec<_> = album.items.into_iter().map(|i| i.track).collect();
        tracks.sort_by_key(|t| (t.disc, t.track, t.path.clone()));
        Ok(Arc::new(Files {
            doubles: Vec::new(),
            version: folder.to_string(),
            read: false,
            tracks,
        }))
    }

    /// The album's art, or none while it is read for the first time, which
    /// takes a moment on a large album: every file is read for its pictures.
    /// The page is drawn again once it has been.
    pub(in crate::web) async fn art(s: &UiState, path: &str) -> Option<Arc<Art>> {
        let at = (Self::shown_of(s), folder(path).await);
        let mut shelf = s.shelf.0.lock();
        let kept = shelf.art.get(path).cloned();
        if let Some((a, art)) = &kept
            && Self::stands(*a, at)
        {
            return Some(art.clone());
        }
        if shelf.reading.insert(path.to_string()) {
            let (s, path) = (s.clone(), path.to_string());
            tokio::spawn(async move {
                let art = s.app.library.art(&path).await;
                let art = art.map_err(|e| format!("{e:#}"));
                let cover = art.as_ref().ok().and_then(cover_version);
                s.shelf.0.write(|shelf| {
                    shelf.reading.remove(&path);
                    shelf.art.retain(|_, (a, _)| a.0 == at.0.0);
                    let art = Arc::new(Art { art, cover });
                    shelf.art.insert(path, ((at.0.0, at.1), art));
                    [Topic::Library]
                });
            });
        }
        kept.map(|(_, art)| art)
    }

    /// Whether what was read of an album is what is shown now. A run writes the
    /// files as it goes, so during one they are as the run found them.
    fn stands(kept: FilesAt, ((at, running), folder): ((ShownOf, bool), u64)) -> bool {
        kept.0 == at && (running || kept.1 == folder)
    }
}

/// The albums the filter admits, newest import first, with their marks.
/// Copies are listed together, every copy of an album the filter admits one
/// of.
async fn listing(s: &UiState, filter: &Filter) -> anyhow::Result<Vec<Row>> {
    let library = &s.app.library;
    let found = library.albums(&filter.terms()).await?;
    // What a list is chosen by is worked out afresh, so what has been put
    // right leaves it; labels may lag.
    let overview = match filter.show.as_str() {
        "dups" | "formats" | "moves" => library.overview().await?,
        _ => library.overview_soon().await?,
    };
    let marks = marks(&overview, &library.root_text());
    let row = |album: LibraryAlbum| Row {
        marks: marks.get(&album.path).cloned(),
        art: library.art_changed(&album),
        album,
        others: Vec::new(),
        leads: false,
    };
    let Some(sets) = copies(&overview, &filter.show) else {
        let rows = found.into_iter().map(row);
        return Ok(match filter.show.as_str() {
            "moves" => rows.filter(|r| r.refile().is_some()).collect(),
            "untagged" => rows.filter(|r| r.album.untagged > 0).collect(),
            "converted" => {
                let converted = library.converted().await?;
                let mut rows: Vec<Row> =
                    rows.filter(|r| converted.contains(&r.album.path)).collect();
                rows.sort_by_key(|r| std::cmp::Reverse(r.album.changed));
                rows
            }
            _ => rows.collect(),
        });
    };
    let all: HashMap<String, LibraryAlbum> = library
        .albums(&[])
        .await?
        .into_iter()
        .map(|a| (a.path.clone(), a))
        .collect();
    let set_of: HashMap<&str, usize> = sets
        .iter()
        .enumerate()
        .flat_map(|(i, set)| set.iter().map(move |p| (p.as_str(), i)))
        .collect();
    let mut listed = HashSet::new();
    let mut out = Vec::new();
    for a in &found {
        let Some(&i) = set_of.get(a.path.as_str()) else {
            continue;
        };
        let held: Vec<&LibraryAlbum> = sets[i].iter().filter_map(|p| all.get(p)).collect();
        if held.len() < 2 || !listed.insert(i) {
            continue;
        }
        for (n, &album) in held.iter().enumerate() {
            out.push(Row {
                others: held
                    .iter()
                    .filter(|o| o.path != album.path)
                    .map(|o| o.path.clone())
                    .collect(),
                leads: n == 0,
                ..row(album.clone())
            });
        }
    }
    Ok(out)
}

/// The copies of each album held more than once, for the lists that show
/// them: those of the same tracks, or those in different formats.
pub(in crate::web) fn copies(o: &Overview, show: &str) -> Option<Vec<Vec<String>>> {
    match show {
        "dups" => Some(
            o.duplicates
                .iter()
                .map(|d| {
                    std::iter::once(&d.keep)
                        .chain(d.spares.iter().map(|s| &s.album))
                        .map(|a| a.path.clone())
                        .collect()
                })
                .collect(),
        ),
        "formats" => Some(o.formats.clone()),
        _ => None,
    }
}

/// The albums `terms` matches, with their marks.
pub(in crate::web) async fn rows(s: &UiState, terms: &[String]) -> anyhow::Result<Vec<Row>> {
    let library = &s.app.library;
    let albums = library.albums(terms).await?;
    let overview = library.overview_soon().await?;
    let marks = marks(&overview, &library.root_text());
    Ok(albums
        .into_iter()
        .map(|album| Row {
            marks: marks.get(&album.path).cloned(),
            art: library.art_changed(&album),
            album,
            others: Vec::new(),
            leads: false,
        })
        .collect())
}

/// The albums ticked in the list (or the one open in detail), or with
/// `all`, every album the filter admits, in list order. There is one at least.
pub(in crate::web) async fn selection(
    s: &UiState,
    form: &[(String, String)],
) -> anyhow::Result<Vec<Row>> {
    let ticked = form.iter().filter(|(k, v)| k == "path" && !v.is_empty());
    let ticked: Vec<_> = ticked.map(|(_, v)| v.as_str()).collect();
    let selected = if field(form, "all").is_some() {
        listing(s, &Filter::from_fields(form)).await?
    } else if ticked.is_empty() {
        Vec::new()
    } else {
        let mut terms = by_path(ticked);
        terms.extend(["added-", "albumartist+", "album+"].map(String::from));
        rows(s, &terms).await?
    };
    anyhow::ensure!(!selected.is_empty(), "Select an album first.");
    Ok(selected)
}
