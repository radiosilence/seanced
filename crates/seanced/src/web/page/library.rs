//! The library as one list of albums, newest import first, narrowed by a
//! search, an import date, or what needs attention (spare copies, albums
//! not where the rules file them). Albums ticked in it are acted on
//! together: every action is previewed album by album first, and applying
//! applies what the preview showed, in the background, reporting each album.
//!
//! Every action names albums by exact path (`path:=…`), so it touches only
//! what the person was shown, and goes through the same `Library` calls as
//! the GraphQL mutations.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher as _};
use std::sync::Arc;

use askama_datastar::Html;
use askamastar::{Address as _, Changes, Live, Page, Part as _, get, view};
use axum::extract::State;
use axum::response::{Response, Result};
use koan_kit_web as kit;

use super::Tab;
use crate::library::{AlbumMove, LibraryAlbum};
use crate::live::{self, Topic};
use crate::web::layout::Frame;
use crate::web::{UiState, pieces};

mod acts;
pub(in crate::web) mod album;
pub(in crate::web) mod art;
pub(in crate::web) mod filter;
pub(in crate::web) mod plan;
pub(in crate::web) mod releases;
pub(in crate::web) mod run;
pub(in crate::web) mod shelf;
pub(in crate::web) mod small;

use acts::Acts;
use album::{Opened, opened};
use filter::{FORMATS, Filter};
pub(in crate::web) use plan::Action;
use plan::Preview;
use plan::edit::BatchForm;
use run::RunPanel;
pub(in crate::web) use run::{Runs, resume};
use shelf::{Listed, Row, Shelf};
use small::small;

/// What a re-file would change, from the album's directory and the one the
/// rules give it. The first three only correct how the folder is written;
/// the fourth moves the album somewhere its folder does not already say.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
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
    let mut h = DefaultHasher::new();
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

/// `slot` if it could be one, or else `lib`: the preview above the list.
fn slot_or_lib(slot: &str) -> &str {
    let could = !slot.is_empty() && slot.chars().all(|c| c.is_ascii_alphanumeric());
    if could { slot } else { "lib" }
}

/// Albums of a run that are listed at first, and added by each "Show more".
const SHOWN: usize = 200;

#[get("/library")]
#[derive(PartialEq, Eq, Hash)]
pub(in crate::web) struct Library {
    q: String,
    since: String,
    from: String,
    show: String,
    format: String,
    /// The albums open in their rows, by path, so several can be worked on at
    /// once.
    album: Vec<String>,
    /// Every album is drawn, and not the head of the list alone.
    whole: bool,
    /// Albums of the run that are listed.
    #[default(SHOWN)]
    ran: usize,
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
    /// The albums listed that are open.
    open: BTreeMap<String, Opened>,
    /// Another once anything in the list is.
    version: u64,
}

impl Page for Library {
    type Cx = State<UiState>;
    type View = LibraryView;

    async fn load(&self, s: &State<UiState>) -> Result<LibraryView> {
        let filter = self.filter();
        let root = s.app.library.root_text();
        let listed = Shelf::list(s, &filter).await;
        let mut open = BTreeMap::new();
        let mut version = DefaultHasher::new();
        if let Some(Ok(listed)) = &listed {
            listed.version.hash(&mut version);
            for row in &listed.rows {
                let path = &row.album.path;
                if self.album.contains(path) {
                    let opened = opened(s, &root, row).await;
                    opened.detail.hash(&mut version);
                    open.insert(path.clone(), opened);
                }
            }
        }
        Ok(LibraryView {
            frame: Frame::of(&s.app, Tab::Library).await?,
            at: self.clone(),
            filter,
            root,
            run: RunPanel::live(self.clone(), s).await?,
            listed,
            open,
            version: version.finish(),
        })
    }

    fn changes(&self, _: &State<UiState>) -> Changes {
        live::follow([Topic::Library])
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
    fn head<'a>(&self, list: &'a Listed) -> &'a [Row] {
        list.pieces().next().unwrap_or_default()
    }
    /// What is after the head, where all of the list is drawn.
    fn pieces<'a>(&self, list: &'a Listed) -> impl Iterator<Item = &'a [Row]> {
        let drawn = if self.at.whole { usize::MAX } else { 0 };
        list.pieces().skip(1).take(drawn)
    }
    /// The link to all of the list, where that is longer than what is drawn.
    fn rest(&self, list: &Listed) -> Option<Html> {
        let is_part = !self.at.whole && self.head(list).len() < list.rows.len();
        is_part.then(|| self.at.whole(true).rest(pieces::REST, self.version))
    }
    /// What the list is narrowed by, whatever is open in it.
    fn list(&self) -> Library {
        self.at.album(Vec::new()).ran(SHOWN).whole(false)
    }
    /// Opens the album on `r` in its row, or closes it. It is no submit until it is pressed, which the frame sees to.
    fn toggle(&self, r: &Row) -> kit::Button<'static> {
        let path = &r.album.path;
        let is_open = self.open.contains_key(path);
        let title = kit::Button::link(self.title(r))
            .attr("aria-expanded", is_open.to_string())
            .class("min-w-0 text-left text-body font-semibold normal-case wrap-anywhere")
            .class("text-brand no-underline")
            .class("hover:text-brand hover:underline active:text-brand active:opacity-60");
        if is_open {
            title.attr("form", self.shut(path))
        } else {
            title
                .attr("form", "lib-open")
                .named(Library::ALBUM, path.clone())
        }
    }
    fn cover(&self, r: &Row) -> kit::Artwork<'static> {
        small(&r.album.path, r.art)
    }
    fn row_id(&self, r: &Row) -> String {
        format!("r{}", key(&r.album.path))
    }
    /// The form that closes the album at `path`.
    fn shut(&self, path: &str) -> String {
        format!("{}-shut", slot_of(path))
    }
    /// The albums open but for the one at `path`.
    fn others_open<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a String> {
        self.at.album.iter().filter(move |open| *open != path)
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
    askama_datastar::events([part.close(slot_or_lib(&slot))])
}
