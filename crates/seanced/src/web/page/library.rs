//! The library as one list of albums, newest import first, narrowed by a
//! search, an import date, or what needs attention (spare copies, albums
//! not where the rules file them). Albums ticked in it are acted on
//! together: every action is previewed album by album first, and applying
//! applies what the preview showed, in the background, reporting each album.
//!
//! Every action names albums by exact path (`path:=…`), so it touches only
//! what the person was shown, and goes through the same `Library` calls as
//! the GraphQL mutations.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use askama::Template;
use askama_datastar::Html;
use askamastar::{Address as _, Changes, Page, get, view};
use axum::extract::State;
use axum::response::{IntoResponse, Response, Result};
use koan_kit_web as kit;

use super::Tab;
use crate::art::{AlbumArt, Image};
use crate::library::{AlbumMove, Doubled, LibraryAlbum, Overview, by_path};
use crate::live::Topic;
use crate::web::layout::{Frame, changes};
use crate::web::{Draw, UiState, failed, field};

pub(in crate::web) mod plan;
pub(in crate::web) mod run;

pub(in crate::web) use plan::{Action, previewed, title_of};
pub(in crate::web) use run::{Runs, resume};

/// What a re-file would change, from the album's directory and the one the
/// rules give it. The first three only correct how the folder is written;
/// the fourth moves the album somewhere its folder does not already say.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(in crate::web) enum Change {
    FileNames,
    Spelling,
    Year,
    Tags,
    Refused,
}

impl Change {
    pub(in crate::web) fn of(m: &AlbumMove) -> Self {
        let Some(to) = m.to.as_deref() else {
            return Self::Refused;
        };
        let spelling = |s: &str| s.replace('_', "-");
        if m.from == to {
            Self::FileNames
        } else if spelling(&m.from) == spelling(to) {
            Self::Spelling
        } else if without_years(&spelling(&m.from)) == without_years(&spelling(to)) {
            Self::Year
        } else {
            Self::Tags
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::FileNames => "file names only",
            Self::Spelling => "folder spelling",
            Self::Year => "year in the folder name",
            Self::Tags => "tags disagree with the folder",
            Self::Refused => "stays here",
        }
    }
}

/// Every run of four digits replaced, so paths differing only in a year
/// compare equal.
pub(in crate::web) fn without_years(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut digits = String::new();
    for c in s.chars().chain(std::iter::once('\0')) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        if digits.len() == 4 {
            out.push('#');
        } else {
            out.push_str(&digits);
        }
        digits.clear();
        if c != '\0' {
            out.push(c);
        }
    }
    out
}

/// An album's id in the page: the same for the same path in every render,
/// so a result lands on its own row whatever has moved around it.
pub(in crate::web) fn key(path: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn rel<'a>(root: &str, p: &'a str) -> &'a str {
    p.strip_prefix(root)
        .map(|r| r.trim_start_matches('/'))
        .unwrap_or(p)
}

/// When an album was imported: how long ago within the week, else the date.
fn imported(secs: Option<i64>) -> Option<kit::Time<'static>> {
    let secs = secs?;
    let time = kit::Time::seconds(secs);
    Some(if chrono::Utc::now().timestamp() - secs < 7 * 86_400 {
        time.relative()
    } else {
        time.date()
    })
}

/// What the list shows: a search, an import date, and which albums.
#[derive(Clone, Default, Debug, PartialEq, serde::Deserialize, Eq, Hash)]
#[serde(default)]
pub(in crate::web) struct Filter {
    #[serde(deserialize_with = "trimmed")]
    pub(in crate::web) q: String,
    /// `today`, `week`, `month`, or `date` with `from` (`YYYY-MM-DD`).
    #[serde(deserialize_with = "trimmed")]
    pub(in crate::web) since: String,
    #[serde(deserialize_with = "trimmed")]
    pub(in crate::web) from: String,
    /// Empty for every album, `dups`, `formats`, `moves`, `converted` or
    /// `untagged`.
    #[serde(deserialize_with = "trimmed")]
    pub(in crate::web) show: String,
    /// Empty for every format, else one of [`FORMATS`].
    #[serde(deserialize_with = "trimmed")]
    pub(in crate::web) format: String,
}

/// The formats the list can be narrowed to, as sift names them: an album's
/// format is its first track's.
pub(in crate::web) const FORMATS: &[&str] = &[
    "FLAC", "WAV", "AIFF", "ALAC", "WavPack", "APE", "MP3", "AAC", "OGG", "Opus",
];

/// What an open album's detail is named, in its row; everything the detail
/// holds is named after it.
pub(in crate::web) fn slot_of(path: &str) -> String {
    format!("a{}", key(path))
}

/// The slot a form names, or `lib` (the preview above the list) when it
/// names none or something that could not be one.
fn slot_in(form: &[(String, String)]) -> String {
    field(form, "slot")
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("lib")
        .to_string()
}

fn trimmed<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = <String as serde::Deserialize>::deserialize(d)?;
    Ok(s.trim().to_string())
}

impl Filter {
    /// The filter a posted form carries alongside its other fields.
    pub(in crate::web) fn from_fields(f: &[(String, String)]) -> Self {
        use serde::Deserialize as _;
        use serde::de::value::{Error, MapDeserializer};
        let pairs = f.iter().map(|(k, v)| (k.as_str(), v.as_str()));
        Self::deserialize(MapDeserializer::<_, Error>::new(pairs)).unwrap_or_default()
    }

    /// The earliest import time the filter admits, in seconds. Days,
    /// weeks (from Monday) and months start at midnight where `now` is.
    pub(in crate::web) fn since_secs<Tz: chrono::TimeZone>(
        &self,
        now: chrono::DateTime<Tz>,
    ) -> Option<i64> {
        let tz = now.timezone();
        let day = |d: chrono::NaiveDate| {
            tz.from_local_datetime(&d.and_hms_opt(0, 0, 0)?)
                .earliest()
                .map(|t| t.timestamp())
        };
        match self.since.as_str() {
            "today" => day(now.date_naive()),
            "week" => {
                use chrono::Datelike;
                let today = now.date_naive();
                day(today - chrono::Duration::days(today.weekday().num_days_from_monday().into()))
            }
            "month" => {
                use chrono::Datelike;
                day(now.date_naive().with_day(1)?)
            }
            "date" => chrono::NaiveDate::parse_from_str(&self.from, "%Y-%m-%d")
                .ok()
                .and_then(day),
            _ => None,
        }
    }

    /// The query: the search's terms, the import date, then newest first.
    /// A sort in the search comes before the default one.
    pub(in crate::web) fn terms(&self) -> Vec<String> {
        let mut terms: Vec<String> = self.q.split_whitespace().map(String::from).collect();
        if let Some(t) = self.since_secs(chrono::Local::now()) {
            terms.push(format!("added:{t}.."));
        }
        if let Some(f) = FORMATS.iter().find(|f| **f == self.format) {
            terms.push(format!("format:={f}"));
        }
        terms.extend(["added-", "albumartist+", "album+"].map(String::from));
        terms
    }
}

/// What the whole library says about one album beyond its tags.
#[derive(Clone)]
struct Marks {
    /// Held more than once: the copy kept, and for a spare, why it is one.
    dup: Option<Dup>,
    /// Not where the rules file it: what would change, and where it would go
    /// or why it cannot.
    refile: Option<(Change, Result<String, String>)>,
}

#[derive(Clone)]
pub(in crate::web) struct Dup {
    keep: String,
    /// Why this copy is spare; none for the copy kept.
    spare: Option<String>,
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

pub(in crate::web) struct Row {
    album: LibraryAlbum,
    marks: Option<Marks>,
    /// The album's other copies, in a list of those.
    others: Vec<String>,
    /// The first of its copies.
    leads: bool,
}

impl Row {
    fn spare(&self) -> Option<&str> {
        self.marks.as_ref()?.dup.as_ref()?.spare.as_deref()
    }
    fn kept(&self) -> bool {
        self.marks
            .as_ref()
            .and_then(|m| m.dup.as_ref())
            .is_some_and(|d| d.spare.is_none())
    }
    fn refile(&self) -> Option<&(Change, Result<String, String>)> {
        self.marks.as_ref()?.refile.as_ref()
    }
}

/// What the page shows of the library, kept until the library changes: an
/// open page is drawn again several times a second while anything downloads,
/// and a list is seconds to work out at worst, a detail every file of an album
/// read. While a run goes over the library, each stays as the run found it, so
/// neither the rows nor what is ticked in them moves underneath the person.
#[derive(Clone, Default)]
pub(in crate::web) struct Shelf(Arc<parking_lot::Mutex<Shelved>>);

#[derive(Default)]
struct Shelved {
    /// The last lists shown, the latest last.
    lists: Vec<(ListKey, ShownOf, Result<Arc<Listed>, String>)>,
    /// The lists being worked out.
    listing: HashSet<ListKey>,
    files: HashMap<String, (FilesAt, Arc<Files>)>,
    art: HashMap<String, (FilesAt, Arc<Art>)>,
    /// The albums whose art is being read.
    reading: HashSet<String>,
}

/// A filter, and the time it admits imports since, which moves with the day.
type ListKey = (Filter, Option<i64>);

/// See [`run::LibraryRun::shown_of`].
type ShownOf = (u64, u64, u64);

/// The same, and what the album's folder held: a cover or a tag changed by
/// another program is not in the index.
type FilesAt = (ShownOf, u64);

/// Lists kept: one a page, for a few pages open at once.
const LISTS: usize = 8;

/// How long a page waits for its list before it is drawn without, or with the
/// one before: most are ready well within it.
const LIST_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// The albums a filter admits.
struct Listed {
    rows: Vec<Row>,
    /// Spare copies among them.
    spares: usize,
}

/// What an open album's files hold.
struct Files {
    tracks: Vec<sift::meta::Track>,
    doubles: Vec<Doubled>,
    /// What the tracks say as one word. What was asked for of the album is
    /// closed when it changes, since a form filled from the old tags would
    /// write them back.
    version: String,
}

/// An album's art, and the address of its cover.
struct Art {
    art: Result<AlbumArt, String>,
    cover: Option<String>,
}

/// What the folder at `path` holds, as one number that differs once a file in
/// it is added, removed or written.
pub(in crate::web) async fn folder(path: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    fn read(
        dir: &std::path::Path,
        found: &mut Vec<(std::path::PathBuf, u64, Option<std::time::SystemTime>)>,
    ) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            match entry.metadata() {
                Ok(m) if m.is_dir() => read(&entry.path(), found),
                Ok(m) => found.push((entry.path(), m.len(), m.modified().ok())),
                Err(_) => {}
            }
        }
    }
    let path = std::path::PathBuf::from(path);
    let mut found = Vec::new();
    let found = tokio::task::spawn_blocking(move || {
        read(&path, &mut found);
        found.sort();
        found
    });
    let mut hasher = std::hash::DefaultHasher::new();
    found.await.unwrap_or_default().hash(&mut hasher);
    hasher.finish()
}

impl Shelf {
    /// What the library is shown as of, and whether a run is going over it.
    fn shown_of(s: &UiState) -> (ShownOf, bool) {
        let run = s.library.run.read();
        (run.shown_of(&s.app.library), run.running())
    }

    /// The list for `filter`, or none while it is worked out for the first
    /// time. The one before stands while another is, and the page is drawn
    /// again once there is one.
    async fn list(s: &UiState, filter: &Filter) -> Option<Result<Arc<Listed>, String>> {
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
            let work = tokio::spawn({
                let (s, key) = (s.clone(), key.clone());
                async move {
                    let list = listing(&s, &key.0).await;
                    let list = list.map_err(|e| format!("{e:#}")).map(|rows| {
                        Arc::new(Listed {
                            spares: rows.iter().filter(|r| r.spare().is_some()).count(),
                            rows,
                        })
                    });
                    {
                        let mut shelf = s.shelf.0.lock();
                        shelf.listing.remove(&key);
                        shelf.lists.retain(|(k, _, _)| *k != key);
                        if shelf.lists.len() == LISTS {
                            let _ = shelf.lists.remove(0);
                        }
                        shelf.lists.push((key, at, list));
                    }
                    crate::live::changed(Topic::Library);
                }
            });
            let _ = tokio::time::timeout(LIST_WAIT, work).await;
        }
        kept(s).map(|(_, list)| list)
    }

    async fn files(s: &UiState, path: &str) -> anyhow::Result<Arc<Files>> {
        let at = (Self::shown_of(s), folder(path).await);
        if let Some((a, files)) = s.shelf.0.lock().files.get(path)
            && Self::stands(*a, at)
        {
            return Ok(files.clone());
        }
        let library = &s.app.library;
        let tracks = library.tracks(path).await?;
        let files = Arc::new(Files {
            doubles: library.doubles(path, &tracks),
            version: key(&format!("{tracks:?}")),
            tracks,
        });
        let mut shelf = s.shelf.0.lock();
        shelf.files.retain(|_, (a, _)| a.0 == at.0.0);
        shelf
            .files
            .insert(path.to_string(), ((at.0.0, at.1), files.clone()));
        Ok(files)
    }

    /// The album's art, or none while it is read for the first time, which
    /// takes a moment on a large album: every file is read for its pictures.
    /// The page is drawn again once it has been.
    async fn art(s: &UiState, path: &str) -> Option<Arc<Art>> {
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
                let cover = art.as_ref().ok().and_then(cover_url);
                {
                    let mut shelf = s.shelf.0.lock();
                    shelf.reading.remove(&path);
                    shelf.art.retain(|_, (a, _)| a.0 == at.0.0);
                    let art = Arc::new(Art { art, cover });
                    shelf.art.insert(path, ((at.0.0, at.1), art));
                }
                crate::live::changed(Topic::Library);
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
    let marks = marks(&overview, &library.root().to_string_lossy());
    let row = |album: LibraryAlbum| Row {
        marks: marks.get(&album.path).cloned(),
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
async fn rows(s: &UiState, terms: &[String]) -> anyhow::Result<Vec<Row>> {
    let library = &s.app.library;
    let albums = library.albums(terms).await?;
    let overview = library.overview_soon().await?;
    let marks = marks(&overview, &library.root().to_string_lossy());
    Ok(albums
        .into_iter()
        .map(|album| Row {
            marks: marks.get(&album.path).cloned(),
            album,
            others: Vec::new(),
            leads: false,
        })
        .collect())
}

/// Albums drawn at first, and added by each "Show more". Every row carries
/// its checkbox and link, and a browser drawing a whole large library at
/// once stalls for seconds.
const SHOWN: usize = 200;

#[get("/library")]
pub(in crate::web) struct Library {
    q: String,
    since: String,
    from: String,
    show: String,
    format: String,
    /// The albums open in their rows, by path, so several can be worked on at
    /// once.
    album: Vec<String>,
    #[default(SHOWN)]
    shown: usize,
}

impl Library {
    /// The whole list, with the album at `path` open in it.
    pub(in crate::web) fn showing(path: &str) -> Self {
        Self::at().album(vec![path.to_string()])
    }

    fn filter(&self) -> Filter {
        let text = |s: &str| s.trim().to_string();
        Filter {
            q: text(&self.q),
            since: text(&self.since),
            from: text(&self.from),
            show: text(&self.show),
            format: text(&self.format),
        }
    }

    /// The same list with the album at `path` opened in its row, or closed.
    fn toggled(&self, path: &str) -> Self {
        let mut open = self.album.clone();
        if open.iter().any(|p| p == path) {
            open.retain(|p| p != path);
        } else {
            open.push(path.to_string());
        }
        self.album(open)
    }
}

#[view("library/page.html")]
pub(in crate::web) struct LibraryView {
    frame: Frame,
    at: Library,
    filter: Filter,
    root: String,
    run: Html,
    /// The albums the filter admits, or why there are none. None while they are
    /// worked out.
    listed: Option<Result<Arc<Listed>, String>>,
    /// The albums drawn that are open.
    open: HashMap<String, Opened>,
}

/// An album open in its row.
struct Opened {
    detail: Html,
    /// What its actions send. The list is a form, and there is no form within
    /// a form, so these stand after it and the buttons name them.
    forms: Html,
}

impl Page for Library {
    type Cx = State<UiState>;
    type View = LibraryView;

    async fn load(&self, s: &State<UiState>) -> Result<LibraryView> {
        let filter = self.filter();
        let root = s.app.library.root().to_string_lossy().into_owned();
        let listed = Shelf::list(s, &filter).await;
        let mut open = HashMap::new();
        let rows = listed.iter().flatten();
        for row in rows.flat_map(|l| l.rows.iter().take(self.shown)) {
            let path = &row.album.path;
            if self.album.contains(path) {
                let close = self.toggled(path).to_string();
                open.insert(path.clone(), opened(s, &root, row, close).await);
            }
        }
        let run = run::RunPanel {
            run: &s.library.run.read(),
            root: &root,
        }
        .draw();
        Ok(LibraryView {
            frame: Frame::of(&s.app, Tab::Library).await,
            at: self.clone(),
            filter,
            root,
            run,
            listed,
            open,
        })
    }

    fn changes(&self, s: &State<UiState>) -> Option<Changes> {
        Some(changes(s, &[Topic::Library]))
    }
}

impl LibraryView {
    /// The formats the list can be narrowed to.
    fn formats(&self) -> kit::Select<'static> {
        kit::Select::new(Library::FORMAT)
            .label("Format")
            .option("", "any format")
            .options(FORMATS.iter().map(|f| (*f, *f)))
            .selected(self.filter.format.clone())
            .submits()
            .class("flex-auto")
    }
    /// The selection the list's boxes belong to. Bin spares shows while a spare is ticked, or while "all" is and
    /// some match is a spare.
    fn selection(&self, list: &Listed) -> kit::Selection<'static> {
        let selection = kit::Selection::new("lib-sel", "path").total(list.rows.len());
        if list.spares > 0 {
            selection.all_have("spare")
        } else {
            selection
        }
    }
    fn drawn<'a>(&self, list: &'a Listed) -> &'a [Row] {
        &list.rows[..list.rows.len().min(self.at.shown)]
    }
    /// How many albums are past those drawn.
    fn left(&self, list: &Listed) -> usize {
        list.rows.len().saturating_sub(self.at.shown)
    }
    fn more(&self) -> String {
        let shown = self.at.shown.saturating_add(SHOWN);
        self.at.shown(shown).to_string()
    }
    fn row_id(&self, r: &Row) -> String {
        format!("r{}", key(&r.album.path))
    }
    fn toggle(&self, r: &Row) -> String {
        self.at.toggled(&r.album.path).to_string()
    }
    fn opened(&self, r: &Row) -> Option<&Opened> {
        self.open.get(&r.album.path)
    }
    fn rel<'a>(&self, p: &'a str) -> &'a str {
        rel(&self.root, p)
    }
    fn imported(&self, a: &LibraryAlbum) -> Option<kit::Time<'static>> {
        imported(match self.filter.show.as_str() {
            "converted" => a.changed,
            _ => a.added,
        })
    }
    /// Keeps the copy on `r` and bins the rest.
    fn keep(&self, r: &Row) -> kit::Button<'static> {
        let rest = match r.others.len() {
            1 => "the other".to_string(),
            n => format!("the other {n}"),
        };
        let binned: Vec<&str> = r.others.iter().map(|o| self.rel(o)).collect();
        let held = r.others.iter().chain([&r.album.path]);
        let keep = run::Keep::at(
            &self.filter.show,
            copies_key(held.map(String::as_str)),
            key(&r.album.path),
        );
        kit::Button::bordered(format!("Keep this, bin {rest}"))
            .post(keep.to_string())
            .confirm(format!("Keep this copy and bin {rest}?"), "Bin")
            .detail(format!("To the bin: {}", binned.join("; ")))
            .compact()
    }
    fn title(&self, r: &Row) -> String {
        r.album
            .album
            .clone()
            .unwrap_or_else(|| self.rel(&r.album.path).to_string())
    }
}

/// The copies of an album as one word, the same whatever order they are in, by
/// which an action knows them from what they have since become.
fn copies_key<'a>(paths: impl IntoIterator<Item = &'a str>) -> String {
    let mut paths: Vec<&str> = paths.into_iter().collect();
    paths.sort_unstable();
    key(&paths.join("\n"))
}

/// What is read into an open album, or above the list, by asking for it: it
/// is the browser's once there, so the page being drawn again leaves it.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(in crate::web) enum Part {
    Art,
    Retag,
    Edit,
    Preview,
}

impl Part {
    const ALL: [Self; 4] = [Self::Art, Self::Retag, Self::Edit, Self::Preview];

    fn word(self) -> &'static str {
        match self {
            Self::Art => "art",
            Self::Retag => "retag",
            Self::Edit => "edit",
            Self::Preview => "preview",
        }
    }

    /// Empties it, wherever `slot` has one.
    fn close(self, slot: &str) -> axum::response::sse::Event {
        askama_datastar::clear(&format!("#{slot}-{}", self.word())).into()
    }
}

/// Closes a preview or a form.
#[get("/library/close/{slot}/{part}")]
pub(in crate::web) struct Dismiss {
    slot: String,
    part: Part,
}

pub(in crate::web) async fn dismiss(Dismiss { slot, part }: Dismiss) -> Response {
    let slot = slot_in(&[("slot".to_string(), slot)]);
    askama_datastar::events([part.close(&slot)])
}

/// Where an open album's art is chosen: a file or a URL.
#[get("/library/album/art")]
pub(in crate::web) struct ArtForm {
    path: String,
}

#[derive(Template)]
#[template(path = "library/art_form.html")]
struct ArtFormView {
    slot: String,
    path: String,
}

impl ArtFormView {
    fn image_input(&self) -> kit::Input<'static> {
        kit::Input::new(kit::InputKind::File, "image").attr("accept", "image/jpeg,image/png")
    }
}

pub(in crate::web) async fn art_form(ArtForm { path }: ArtForm) -> Response {
    let slot = slot_of(&path);
    crate::web::one(ArtFormView { slot, path }.draw())
}

#[derive(Template)]
#[template(path = "library/album.html")]
struct AlbumView<'a> {
    root: &'a str,
    slot: &'a str,
    row: &'a Row,
    files: &'a Files,
    art: Html,
    /// The address with it closed.
    close: String,
}

/// What an open album's actions send.
#[derive(Template)]
#[template(path = "library/album_forms.html")]
struct AlbumForms<'a> {
    slot: &'a str,
    path: &'a str,
    files: &'a Files,
}

/// An album's art: the cover shown, the cover files beside it and the
/// pictures embedded in its files.
#[derive(Template)]
#[template(path = "library/art.html")]
struct ArtView<'a> {
    slot: &'a str,
    title: &'a str,
    /// None while it is read.
    art: Option<&'a Art>,
}

impl ArtView<'_> {
    fn files(&self) -> impl Iterator<Item = &crate::art::FileArt> {
        let art = self.art.and_then(|a| a.art.as_ref().ok());
        art.into_iter().flat_map(|a| &a.files)
    }
    /// The pictures embedded in its files, each kind once, with how many
    /// files carry it.
    fn embedded(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = Vec::new();
        for f in self.files() {
            for p in &f.pictures {
                let desc = picture(p);
                match out.iter_mut().find(|(d, _)| *d == desc) {
                    Some((_, n)) => *n += 1,
                    None => out.push((desc, 1)),
                }
            }
        }
        out
    }
    /// Files whose pictures could not be read.
    fn unreadable(&self) -> usize {
        self.files().filter(|f| f.error.is_some()).count()
    }
    fn cover_file(&self, c: &crate::art::CoverFile) -> String {
        let size = match (c.width, c.height) {
            (Some(w), Some(h)) => format!(", {w}×{h}"),
            _ => String::new(),
        };
        format!("{}{size}, {}", c.name, kit::size(c.bytes))
    }
}

impl Files {
    /// Spare files with the same samples as the one kept.
    fn same(&self) -> Vec<&str> {
        self.doubles
            .iter()
            .flat_map(|d| &d.spare)
            .filter(|(_, same)| *same)
            .map(|(f, _)| f.as_str())
            .collect()
    }
    /// Files of tracks held twice whose audio differs, for a person to choose
    /// between.
    fn differing(&self) -> Vec<&str> {
        self.doubles
            .iter()
            .filter(|d| d.spare.iter().any(|(_, same)| !same))
            .flat_map(|d| {
                let spare = d.spare.iter().filter(|(_, same)| !same);
                std::iter::once(&d.keep).chain(spare.map(|(f, _)| f))
            })
            .map(String::as_str)
            .collect()
    }
}

impl AlbumView<'_> {
    fn track_id(&self, t: &sift::meta::Track) -> String {
        format!("{}-t{}", self.slot, key(&t.path.to_string_lossy()))
    }
    fn bin_label(&self) -> &'static str {
        if self.row.spare().is_some() {
            "Bin this copy"
        } else {
            "Bin"
        }
    }
    fn rel<'b>(&self, p: &'b str) -> &'b str {
        rel(self.root, p)
    }
    fn title(&self) -> String {
        title_of(&self.row.album)
    }
    fn file(&self, t: &sift::meta::Track) -> String {
        t.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
    fn length(&self, t: &sift::meta::Track) -> String {
        let s = t.duration.as_secs();
        format!("{}:{:02}", s / 60, s % 60)
    }
    /// Every tag the file carries that sift reads, as a person names it.
    fn tags(&self, t: &sift::meta::Track) -> Vec<(&'static str, String)> {
        let list = |v: &[String]| v.join("; ");
        let num = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
        let o = |v: &Option<String>| v.clone().unwrap_or_default();
        [
            ("title", o(&t.title)),
            ("artist", o(&t.artist)),
            ("artists", list(&t.artists)),
            ("album", o(&t.album)),
            ("album artist", o(&t.album_artist)),
            ("album artists", list(&t.album_artists)),
            ("track", num(t.track)),
            ("tracks", num(t.track_total)),
            ("disc", num(t.disc)),
            ("discs", num(t.disc_total)),
            ("date", o(&t.date)),
            ("original date", o(&t.original_date)),
            ("genre", o(&t.genre)),
            ("label", o(&t.label)),
            ("catalogue number", o(&t.catalog_number)),
            ("country", o(&t.country)),
            ("media", o(&t.media)),
            ("release type", list(&t.release_types)),
            (
                "compilation",
                if t.compilation {
                    "yes".into()
                } else {
                    String::new()
                },
            ),
            ("MusicBrainz release", o(&t.mb_album_id)),
            ("MusicBrainz release group", o(&t.mb_release_group_id)),
            ("MusicBrainz recording", o(&t.mb_recording_id)),
            ("MusicBrainz track", o(&t.mb_track_id)),
            ("MusicBrainz artists", list(&t.mb_artist_ids)),
            ("MusicBrainz album artists", list(&t.mb_album_artist_ids)),
            (
                "audio",
                [
                    t.format.clone(),
                    t.bit_depth.map(|b| format!("{b}-bit")).unwrap_or_default(),
                    t.sample_rate
                        .map(|r| format!("{:.1} kHz", r as f64 / 1000.0))
                        .unwrap_or_default(),
                    t.bitrate.map(|b| format!("{b} kbps")).unwrap_or_default(),
                ]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
            ),
        ]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .collect()
    }
}

/// The album on `row`, open in it: its files and their tags, its art, where
/// the rules file it, and what can be done to it.
async fn opened(s: &UiState, root: &str, row: &Row, close: String) -> Opened {
    let path = row.album.path.as_str();
    let slot = &slot_of(path);
    match Shelf::files(s, path).await {
        Ok(files) => {
            let art = ArtView {
                slot,
                title: path.rsplit('/').next().unwrap_or_default(),
                art: Shelf::art(s, path).await.as_deref(),
            }
            .draw();
            Opened {
                detail: AlbumView {
                    root,
                    slot,
                    row,
                    files: &files,
                    art,
                    close,
                }
                .draw(),
                forms: AlbumForms {
                    slot,
                    path,
                    files: &files,
                }
                .draw(),
            }
        }
        Err(e) => Opened {
            detail: AlbumTrouble {
                slot,
                error: format!("{e:#}"),
            }
            .draw(),
            forms: Html::new(),
        },
    }
}

/// What stands in an album's row when it cannot be read.
#[derive(Template)]
#[template(path = "library/album_trouble.html")]
struct AlbumTrouble<'a> {
    slot: &'a str,
    error: String,
}

/// The address of the album's cover, when it has one, versioned by the
/// file it comes from so a browser keeps it until the art changes. The
/// file is the one [`crate::library::Library::cover`] serves: the leading
/// cover image, or else the first file with a picture embedded.
fn cover_url(art: &AlbumArt) -> Option<String> {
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
    let version = key(&format!("{}:{}:{modified}", source.display(), meta.len()));
    Some(Cover::at().path(&art.path).v(version).to_string())
}

#[get("/library/album/cover")]
pub(in crate::web) struct Cover {
    path: String,
    v: String,
}

/// An album's cover: its leading cover image, or the front cover embedded
/// in its first file. Only albums the library's index holds are served. A
/// versioned address names one version of the art, so it is kept for good.
pub(in crate::web) async fn cover(State(s): State<UiState>, Cover { path, v }: Cover) -> Response {
    let Ok(Some((bytes, _))) = s.app.library.cover(&path).await else {
        return http::StatusCode::NOT_FOUND.into_response();
    };
    image_response(bytes, !v.is_empty())
}

pub(in crate::web) fn image_response(bytes: Vec<u8>, immutable: bool) -> Response {
    let Some(mime) = crate::art::mime_of(&bytes) else {
        return http::StatusCode::NOT_FOUND.into_response();
    };
    let cache = if immutable {
        "private, max-age=31536000, immutable"
    } else {
        "private, no-cache"
    };
    (
        [
            (http::header::CONTENT_TYPE, mime),
            (http::header::CACHE_CONTROL, cache),
        ],
        bytes,
    )
        .into_response()
}

/// Album art previewed and not yet applied, by token: what applying writes
/// is the image the preview showed, not a second fetch of its URL.
pub(in crate::web) type ArtStash = std::sync::Arc<
    parking_lot::Mutex<HashMap<String, (std::time::Instant, std::sync::Arc<Image>)>>,
>;

/// How long a previewed image waits to be applied, and how many wait.
const ART_KEPT: std::time::Duration = std::time::Duration::from_secs(3600);
pub(in crate::web) const ART_HELD: usize = 4;

pub(in crate::web) fn stash(art: &ArtStash, image: Image) -> String {
    let mut held = art.lock();
    held.retain(|_, (at, _)| at.elapsed() < ART_KEPT);
    while held.len() >= ART_HELD {
        let Some(oldest) = held
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        held.remove(&oldest);
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    held.insert(
        token.clone(),
        (std::time::Instant::now(), std::sync::Arc::new(image)),
    );
    token
}

pub(in crate::web) fn stashed(art: &ArtStash, token: &str) -> Option<std::sync::Arc<Image>> {
    art.lock()
        .get(token)
        .filter(|(at, _)| at.elapsed() < ART_KEPT)
        .map(|(_, i)| i.clone())
}

/// An image previewed as an album's new art.
#[get("/library/art/pending/{token}")]
pub(in crate::web) struct PendingArt {
    token: String,
}

pub(in crate::web) async fn pending_art(
    State(s): State<UiState>,
    PendingArt { token }: PendingArt,
) -> Response {
    match stashed(&s.art, &token) {
        Some(image) => image_response(image.bytes.clone(), true),
        None => http::StatusCode::NOT_FOUND.into_response(),
    }
}

/// New art for the album open in detail, from an uploaded image or a URL:
/// read and checked, kept for applying, and previewed as any other action.
pub(in crate::web) async fn art_preview(
    State(s): State<UiState>,
    mut multipart: axum::extract::Multipart,
) -> Response {
    let mut form = Vec::new();
    let mut upload = Vec::new();
    let read: anyhow::Result<()> = async {
        while let Some(field) = multipart.next_field().await? {
            let name = field.name().unwrap_or_default().to_string();
            if name == "image" {
                upload = field.bytes().await?.to_vec();
            } else {
                let value = field.text().await?;
                form.push((name, value));
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = read {
        return failed(&e);
    }
    let url = field(&form, "url")
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let image = if !upload.is_empty() {
        s.app.library.prepare_art(&upload)
    } else if !url.is_empty() {
        s.app.library.fetch_art(&url).await
    } else {
        Err(anyhow::anyhow!("choose an image file or give its URL"))
    };
    match image {
        Ok(image) => {
            let token = stash(&s.art, image);
            form.push(("art".into(), token));
            previewed(s, Action::SetArt, form).await
        }
        Err(e) => failed(&e),
    }
}

/// A picture embedded in a file, as a person reads it.
fn picture(p: &crate::art::Picture) -> String {
    let kind = match p.kind.as_str() {
        "CoverFront" => "front cover",
        "CoverBack" => "back cover",
        "Other" => "other",
        k => k,
    };
    let mut parts = vec![kind.to_string()];
    if let Some(m) = &p.mime {
        parts.push(m.trim_start_matches("image/").to_uppercase());
    }
    if let (Some(w), Some(h)) = (p.width, p.height) {
        parts.push(format!("{w}×{h}"));
    }
    parts.push(kit::size(p.bytes as u64));
    parts.join(", ")
}

/// What an album's re-tag form shows of the releases that fit its files.
enum Search {
    Unasked,
    Asking,
    Failed(String),
    Found {
        candidates: Vec<sift::Candidate>,
        review: Option<String>,
    },
}

#[derive(Template)]
#[template(path = "library/releases.html")]
struct ReleasesView<'a> {
    path: &'a str,
    slot: String,
    discogs: bool,
    search: Search,
}

impl ReleasesView<'_> {
    fn paste_input(&self) -> kit::Input<'static> {
        let hint = if self.discogs {
            "MusicBrainz or Discogs link"
        } else {
            "MusicBrainz link"
        };
        kit::Input::text("pasted")
            .label(hint)
            .placeholder(hint)
            .autocomplete("off")
            .class("basis-full")
    }
}

/// The releases found for an album's files, inside its re-tag form: drawn
/// alone while the search runs, so a link pasted meanwhile is kept.
#[derive(Template)]
#[template(path = "library/found.html")]
struct FoundView {
    slot: String,
    discogs: bool,
    search: Search,
}

/// The form to re-tag an album from a pasted release.
#[get("/library/album/releases")]
pub(in crate::web) struct Releases {
    path: String,
}

pub(in crate::web) async fn releases(
    State(s): State<UiState>,
    Releases { path }: Releases,
) -> Response {
    crate::web::one(
        ReleasesView {
            path: &path,
            slot: slot_of(&path),
            discogs: s.app.jobs.discogs(),
            search: Search::Unasked,
        }
        .draw(),
    )
}

/// The same form with the releases MusicBrainz (and Discogs, when enabled)
/// has for the album's files, closest first, to pick from.
#[get("/library/album/releases/search")]
pub(in crate::web) struct FindReleases {
    path: String,
}

pub(in crate::web) async fn find_releases(
    State(s): State<UiState>,
    FindReleases { path }: FindReleases,
) -> Response {
    let slot = slot_of(&path);
    askama_datastar::stream(async_stream::stream! {
        let discogs = s.app.jobs.discogs();
        let mut view = FoundView { slot, discogs, search: Search::Asking };
        yield crate::web::patch(&view.draw());
        view.search = match s.app.library.rematch(&path).await {
            Ok(r) => Search::Found { candidates: r.candidates, review: r.review },
            Err(e) => Search::Failed(format!("{e:#}")),
        };
        yield crate::web::patch(&view.draw());
    })
    .into_response()
}

/// The albums ticked in the list (or the one open in detail), or with
/// `all`, every album the filter admits, in list order.
async fn selection(s: &UiState, form: &[(String, String)]) -> anyhow::Result<Vec<Row>> {
    let filter = Filter::from_fields(form);
    if field(form, "all").is_some() {
        return listing(s, &filter).await;
    }
    let ticked: Vec<&str> = form
        .iter()
        .filter(|(k, v)| k == "path" && !v.is_empty())
        .map(|(_, v)| v.as_str())
        .collect();
    if ticked.is_empty() {
        return Ok(Vec::new());
    }
    let mut terms = by_path(ticked);
    terms.extend(["added-", "albumartist+", "album+"].map(String::from));
    rows(s, &terms).await
}
