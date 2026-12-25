//! The Downloads tab: the jobs in hand, card by card, then the ones done with.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use askamastar::{Address as _, Changes, Live, Page, Part as _, RouterExt as _, get, post, view};
use axum::Router;
use axum::extract::State;
use axum::response::{Redirect, Result};
use koan_kit_web as kit;
use uuid::Uuid;

use super::__root::{Frame, Tab};
use super::jobs::id::_actions::{Act, Step};
use super::jobs::id::_parts::Card;
use super::jobs::id::Job;
use super::library::_reads::art::small;
use super::library::Library;
use super::search::Search;
use crate::App;
use crate::jobs::views;
use crate::live::{self, Topic};
use crate::web::{MOST, PAGE, Refused, UiState, read};

pub(in crate::web) fn router() -> Router<UiState> {
    Router::new().page::<Downloads>().handle(import_url)
}

#[get("/")]
#[derive(PartialEq, Eq, Hash)]
pub(in crate::web) struct Downloads {
    /// The words narrowing the jobs done with.
    filter: String,
    /// How many are shown of the jobs in hand, and of those done with.
    #[default(PAGE)]
    shown: i64,
    /// The jobs whose list of files is open.
    pub(super) open: BTreeSet<Uuid>,
    /// Searches were once drawn here, at `/?q=…`.
    q: String,
    lossless: String,
}

impl Downloads {
    /// The same page with `job`'s list of files opened, or closed.
    pub(super) fn toggled(&self, job: Uuid) -> Self {
        let mut open = self.open.clone();
        if !open.remove(&job) {
            open.insert(job);
        }
        self.open(open)
    }
}

#[view("index/page.html")]
pub(in crate::web) struct DownloadsView {
    frame: Frame,
    at: Downloads,
    in_hand: InHand,
    settled: Settled,
}

impl Page for Downloads {
    type Cx = State<UiState>;
    type View = DownloadsView;

    async fn load(&self, s: &State<UiState>) -> Result<DownloadsView> {
        if !self.q.trim().is_empty() {
            let search = Search::at()
                .q(vec![self.q.clone()])
                .lossless(&self.lossless);
            return Err(search.redirect().into());
        }
        let settled = Settled::newest(&s.app, self.shown, &self.filter).await?;
        Ok(DownloadsView {
            frame: Frame::of(&s.app, Tab::Downloads).await?,
            in_hand: InHand::of(&s.app, self).await?,
            at: self.clone(),
            settled,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Changes {
        // An album is imported before the library has it, and its cover.
        live::follow([Topic::Jobs, Topic::Library])
    }
}

/// A job that landed or was cancelled, as its one line.
struct Done {
    id: Uuid,
    /// What landed, as filed ("Artist — (Year) Album"), which is the
    /// confirmation a person wants; the query that asked for it otherwise.
    title: String,
    /// The album's page in the library, once it is filed.
    href: Option<String>,
    cover: kit::Artwork<'static>,
    cancelled: bool,
}

impl Done {
    fn press<'a>(&self, button: kit::Button<'a>, step: Step) -> kit::Button<'a> {
        let button = button.class("flex-none").busy_key(self.id.to_string());
        button.post(Act::at(self.id, step))
    }
    /// Forgets it, and the files of one that was cancelled.
    fn clear(&self) -> kit::Button<'static> {
        let clear = self.press(kit::Button::quiet("Clear"), Step::Remove);
        let clear = clear.attr("title", "Forget this entry; the album stays in the library");
        if self.cancelled {
            clear.confirm(
                "Remove this album and delete its downloaded files?",
                "Remove",
            )
        } else {
            clear
        }
    }
}

impl Done {
    /// `art` has when the art of each album in the library last changed.
    fn of(j: crate::db::SettledJob, art: &HashMap<String, i64>) -> Self {
        let title = match j.library_path.as_deref() {
            None => j.title,
            Some(path) => {
                let mut parts = path.rsplit('/');
                match (parts.next(), parts.next()) {
                    (Some(album), Some(artist)) => format!("{artist} — {album}"),
                    _ => path.to_string(),
                }
            }
        };
        let href = j
            .library_path
            .as_ref()
            .map(|path| Library::showing(path).to_string());
        let cover = j.library_path.as_deref();
        let cover = cover.and_then(|path| Some(small(path, *art.get(path)?)));
        Self {
            id: j.id,
            title,
            href,
            cover: cover.unwrap_or_else(kit::Artwork::empty),
            cancelled: j.status == "cancelled",
        }
    }
}

/// The jobs done with: the long part of the list, none of which moves.
struct Settled {
    /// Imported, or cancelled by someone: the newest shown.
    jobs: Vec<Done>,
    /// Older jobs exist beyond those shown.
    more: bool,
    /// Some job is done with, whether or not the filter shows it.
    any: bool,
}

impl Settled {
    async fn newest(app: &App, shown: i64, filter: &str) -> Result<Self> {
        let shown = shown.clamp(1, MOST);
        let filter = filter.trim();
        let mut jobs = read(crate::db::settled_jobs(&app.db, shown + 1, filter)).await?;
        let more = shown < MOST && jobs.len() as i64 > shown;
        jobs.truncate(shown as usize);
        let any = !jobs.is_empty()
            || (!filter.is_empty()
                && !read(crate::db::settled_jobs(&app.db, 1, ""))
                    .await?
                    .is_empty());
        let paths: Vec<_> = jobs
            .iter()
            .filter_map(|j| j.library_path.as_deref())
            .collect();
        let art = read(app.library.art_changed_in(&paths)).await?;
        Ok(Self {
            jobs: jobs.into_iter().map(|j| Done::of(j, &art)).collect(),
            more,
            any,
        })
    }
}

/// The jobs in hand: those waiting on a decision, then those on their way.
#[derive(Default)]
struct InHand {
    /// Review, suspect, failed.
    attention: Vec<Live<Card>>,
    /// Downloading, importing, or waiting on a metadata service.
    underway: Vec<Live<Card>>,
}

impl InHand {
    async fn of(app: &Arc<App>, at: &Downloads) -> Result<Self> {
        let active = read(crate::db::active_jobs(&app.db, at.shown.clamp(1, MOST))).await?;
        let jobs = read(views::job_views(app, active, false)).await?;
        let at = Arc::new(at.clone());
        let mut in_hand = Self::default();
        for job in jobs {
            let card = Card::of(app, job, Some(at.clone())).await?;
            let list = if card.warn {
                &mut in_hand.attention
            } else {
                &mut in_hand.underway
            };
            list.push(card.into_live(app));
        }
        Ok(in_hand)
    }

    fn is_empty(&self) -> bool {
        self.attention.is_empty() && self.underway.is_empty()
    }
}

#[post("/import-url")]
pub(in crate::web) struct ImportUrl {
    url: String,
}

/// A download link, such as a Bandcamp purchase, fetched and imported.
pub(in crate::web) async fn import_url(
    State(s): State<UiState>,
    ImportUrl { url }: ImportUrl,
) -> Result<Redirect, Refused> {
    s.app.jobs.from_url(&url).await?;
    Ok(Downloads::at().redirect())
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::Downloads;

    #[test]
    fn a_list_of_files_opens_and_closes_in_the_address() {
        let (one, two) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let at = Downloads::at().filter("burial");
        let both = at.toggled(two).toggled(one);
        assert_eq!(
            both.to_string(),
            format!("/?filter=burial&open={one}&open={two}")
        );
        assert_eq!(both.toggled(one).toggled(two).to_string(), at.to_string());
    }
}
