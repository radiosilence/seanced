//! The library as one list of albums, newest import first, narrowed by a
//! search, an import date, or what needs attention (spare copies, albums
//! not where the rules file them). Albums ticked in it are acted on
//! together: every action is previewed album by album first, and applying
//! applies what the preview showed, in the background, reporting each album.
//!
//! Every action names albums by exact path (`path:=…`), so it touches only
//! what the person was shown, and goes through the same `Library` calls as
//! the GraphQL mutations.

use std::collections::HashMap;
use std::sync::Arc;

use askamastar::{Address as _, Changes, Live, Page, Part as _, get, view};
use axum::extract::State;
use axum::response::{Response, Result};
use koan_kit_web as kit;

use super::Tab;
use crate::library::{AlbumMove, LibraryAlbum};
use crate::live::{self, Topic};
use crate::web::layout::Frame;
use crate::web::{UiState, field};

mod acts;
pub(in crate::web) mod album;
pub(in crate::web) mod art;
pub(in crate::web) mod filter;
pub(in crate::web) mod plan;
pub(in crate::web) mod releases;
pub(in crate::web) mod run;
pub(in crate::web) mod shelf;

use acts::Acts;
use album::{Opened, opened};
use filter::{FORMATS, Filter};
pub(in crate::web) use plan::Action;
use plan::Preview;
use plan::edit::BatchForm;
use run::RunPanel;
pub(in crate::web) use run::{Runs, resume};
use shelf::{Listed, Row, Shelf};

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
    run: Live<RunPanel>,
    /// The albums the filter admits, or why there are none. None while they are
    /// worked out.
    listed: Option<Result<Arc<Listed>, String>>,
    /// The albums drawn that are open.
    open: HashMap<String, Opened>,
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
        Ok(LibraryView {
            frame: Frame::of(&s.app, Tab::Library).await?,
            at: self.clone(),
            filter,
            root,
            run: RunPanel::live((), s).await?,
            listed,
            open,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([Topic::Library]))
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
    fn acts(&self) -> Acts<'static> {
        Acts {
            form: "lib-sel",
            group: "lib",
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
        let keep = run::start::Keep::at(
            &self.filter.show,
            copies_key(held.map(String::as_str)),
            key(&r.album.path),
        );
        kit::Button::bordered(format!("Keep this, bin {rest}"))
            .post(keep)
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
