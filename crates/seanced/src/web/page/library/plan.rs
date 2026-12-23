//! A library action previewed album by album before anything changes: what
//! each would do, worked out from the same `Library` calls applying makes,
//! with the tags typed into an edit form read back into edits.

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use askama_datastar::ElementPatchMode;
use askamastar::post;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt as _;
use koan_kit_web as kit;

use super::art::stashed;
use super::shelf::{Row, selection};
use super::{Dismiss, Part, slot_in};
use crate::art::Target;
use crate::library::LibraryAlbum;
use crate::web::{Draw, Refused, UiState, field, fields, insert};

pub(in crate::web) mod album;
pub(in crate::web) mod edit;
pub(in crate::web) mod typed;

use album::{Ask, Body, PlannedView, plan_one};
use typed::{batch_edits_from, edits_from};

/// What can be done to the albums ticked in the list.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(in crate::web) enum Action {
    Refile,
    Credit,
    Enrich,
    Reimport,
    Bin,
    /// Tags typed by hand: any field of one album's files, or album-wide
    /// fields across several.
    Edit,
    /// Every picture embedded in the files taken out.
    RemoveArt,
    /// An image chosen for one album, as its art.
    SetArt,
    /// WAV, AIFF and ALAC files converted to FLAC.
    Convert,
    /// Spare files of tracks an album holds twice, binned.
    Doubles,
}

impl Action {
    pub(in crate::web) fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "refile" => Self::Refile,
            "credit" => Self::Credit,
            "enrich" => Self::Enrich,
            "reimport" => Self::Reimport,
            "bin" => Self::Bin,
            "edit" => Self::Edit,
            "remove-art" => Self::RemoveArt,
            "set-art" => Self::SetArt,
            "convert" => Self::Convert,
            "doubles" => Self::Doubles,
            _ => return None,
        })
    }

    pub(in crate::web) fn slug(self) -> &'static str {
        match self {
            Self::Refile => "refile",
            Self::Credit => "credit",
            Self::Enrich => "enrich",
            Self::Reimport => "reimport",
            Self::Bin => "bin",
            Self::Edit => "edit",
            Self::RemoveArt => "remove-art",
            Self::SetArt => "set-art",
            Self::Convert => "convert",
            Self::Doubles => "doubles",
        }
    }

    pub(in crate::web) fn name(self) -> &'static str {
        match self {
            Self::Refile => "Re-file",
            Self::Credit => "Credit artists",
            Self::Enrich => "Enrich",
            Self::Reimport => "Re-tag",
            Self::Bin => "Bin",
            Self::Edit => "Edit tags",
            Self::RemoveArt => "Remove art",
            Self::SetArt => "Set art",
            Self::Convert => "Convert to FLAC",
            Self::Doubles => "Bin spare files",
        }
    }

    pub(in crate::web) fn doing(self) -> &'static str {
        match self {
            Self::Refile => "Re-filing",
            Self::Credit => "Crediting artists on",
            Self::Enrich => "Enriching",
            Self::Reimport => "Re-tagging",
            Self::Bin => "Binning",
            Self::Edit => "Editing",
            Self::RemoveArt => "Removing art from",
            Self::SetArt => "Setting art on",
            Self::Convert => "Converting",
            Self::Doubles => "Binning spare files from",
        }
    }

    pub(in crate::web) fn done(self) -> &'static str {
        match self {
            Self::Refile => "Re-filed",
            Self::Credit => "Credited artists on",
            Self::Enrich => "Enriched",
            Self::Reimport => "Re-tagged",
            Self::Bin => "Binned",
            Self::Edit => "Edited",
            Self::RemoveArt => "Removed art from",
            Self::SetArt => "Set art on",
            Self::Convert => "Converted",
            Self::Doubles => "Binned spare files from",
        }
    }

    /// What the preview says before the albums.
    pub(in crate::web) fn about(self) -> &'static str {
        match self {
            Self::Refile => {
                "Each file moves to where the current naming rules put it. Albums the rules cannot place stay where they are."
            }
            Self::Credit => {
                "Each artist on a collaboration gets a credit of their own (ARTISTS, ALBUMARTISTS and their MusicBrainz ids). The artist and album artist tags read as before."
            }
            Self::Enrich => {
                "Genres, lyrics and artist credits as listed. ReplayGain is measured from the audio as it is applied, so it is not shown here."
            }
            Self::Reimport => {
                "Each album is retagged in place from the release shown, every field listed as it is and as it would be, and re-filed if its new tags put it elsewhere. Nothing is downloaded. Albums the tagger would not match on its own are left unticked."
            }
            Self::Edit => {
                "The fields typed, as each file has them and as they would be, and where the new tags file the album. The albums ticked are edited together: if any file cannot be written, none keep the edit."
            }
            Self::RemoveArt => {
                "Every picture embedded in each file is taken out; the rest of the tags stay. Cover images in the folder are left, and players show those first."
            }
            Self::SetArt => {
                "The image becomes the only picture embedded in each file, as an import embeds art, scaled down past the largest width imports embed. A cover file is written beside them when asked for, and cover images already there move to the bin."
            }
            Self::Doubles => {
                "The spare files move to the bin, nothing is deleted, and the album is re-filed."
            }
            Self::Convert => {
                "Each WAV, AIFF and ALAC file becomes a FLAC of the same samples and tags. An album converts whole or not at all: every FLAC is made and checked before any original goes."
            }
            Self::Bin => {
                "Each album moves to the bin beside the library, out of sight of the shares and the player. Nothing is deleted. Spare copies are ticked; kept and only copies are left for you to tick."
            }
        }
    }

    /// How many albums one preview works out, for the actions that ask
    /// MusicBrainz or LRCLIB, seconds an album. The rest are local and
    /// preview every album selected.
    pub(in crate::web) fn cap(self) -> Option<usize> {
        match self {
            Self::Refile
            | Self::Bin
            | Self::Edit
            | Self::SetArt
            | Self::Convert
            | Self::Doubles => None,
            Self::Credit | Self::Enrich | Self::Reimport | Self::RemoveArt => Some(50),
        }
    }
}

/// New art as a preview hands it to applying: the image kept by token, and
/// where it goes.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(in crate::web) struct ArtChoice {
    pub(in crate::web) token: String,
    pub(in crate::web) embed: bool,
    pub(in crate::web) file: bool,
}

impl ArtChoice {
    /// The choice the art form makes: embedding unless only a cover file
    /// is ticked, as imports embed.
    pub(in crate::web) fn from_form(form: &[(String, String)]) -> Option<Self> {
        let ticked = |k| field(form, k).is_some_and(|v| !v.is_empty());
        Some(Self {
            token: field(form, "art")?.to_string(),
            embed: ticked("embed"),
            file: ticked("file"),
        })
    }

    pub(in crate::web) fn target(&self) -> Target {
        Target {
            embed: self.embed,
            file: self.file,
        }
    }
}

#[derive(Template)]
#[template(path = "library/plan.html")]
struct PlanView<'a> {
    action: Action,
    /// Where it is drawn: `lib`, or an album's slot.
    slot: &'a str,
    selected: usize,
    shown: usize,
    /// The separator credits are split on, carried to applying.
    split: &'a str,
}

pub(in crate::web) fn title_of(a: &LibraryAlbum) -> String {
    match (&a.album_artist, &a.album) {
        (Some(artist), Some(album)) => format!("{artist} — {album}"),
        (None, Some(album)) => album.clone(),
        _ => a.path.rsplit('/').next().unwrap_or_default().to_string(),
    }
}

/// Albums a preview works out at once.
const AT_ONCE: usize = 16;

/// Works out what an action would do to each selected album, streaming each
/// into the preview as it is known. Nothing is changed; the preview ends
/// with the button that applies it.
#[post("/library/preview/{action}")]
pub(in crate::web) struct Preview {
    action: Action,
}

pub(in crate::web) async fn preview(
    Preview { action }: Preview,
    State(s): State<UiState>,
    body: Bytes,
) -> Result<Response, Refused> {
    if matches!(action, Action::Convert | Action::Doubles) {
        return Err(Refused::because("no such action"));
    }
    previewed(s, action, fields(&body)).await
}

pub(in crate::web) async fn previewed(
    s: UiState,
    action: Action,
    form: Vec<(String, String)>,
) -> Result<Response, Refused> {
    let rows = selection(&s, &form).await?;
    if rows.is_empty() {
        return Err(Refused::because("nothing selected"));
    }
    let root = s.app.library.root().to_string_lossy().into_owned();
    let ask = ask(&s, action, &form, &rows).await?;
    let slot = slot_in(&form);
    Ok(askama_datastar::stream(async_stream::stream! {
        let selected = rows.len();
        let shown = action.cap().map_or(selected, |c| selected.min(c));
        let split = field(&form, "split").unwrap_or_default().trim().to_string();
        let shell = PlanView { action, slot: &slot, selected, shown, split: &split };
        yield shell.draw().patch().into();
        let known = if matches!(action, Action::Credit | Action::Enrich) {
            match s.app.library.known_artists().await {
                Ok(k) => k.splitting_on(&split),
                Err(e) => {
                    yield kit::Flash::bad(format!("{e:#}")).patch().into();
                    return;
                }
            }
        } else {
            Default::default()
        };
        let (rows, known, ask) = (Arc::new(rows), Arc::new(known), Arc::new(ask));
        // Each in a task of its own, since reading files blocks the task it
        // is done in.
        let mut plans = futures_util::stream::iter(0..shown)
            .map(|i| {
                let (s, rows, known, ask) = (s.clone(), rows.clone(), known.clone(), ask.clone());
                tokio::spawn(async move { plan_one(&s, action, &rows[i], &known, &ask).await })
            })
            .buffered(AT_ONCE);
        let mut applicable = 0;
        // Where each edited album would be filed: the second headed for a
        // folder is refused when the batch is re-filed.
        let mut filed: HashMap<String, String> = HashMap::new();
        for (i, row) in rows.iter().take(shown).enumerate() {
            yield Progress {
                slot: &slot,
                working: true,
                words: format!("Working out {} of {shown}: {}", i + 1, title_of(&row.album)),
            }
            .draw()
            .patch()
            .into();
            let Some(Ok(mut p)) = plans.next().await else {
                yield kit::Flash::bad("The preview stopped by an internal error.").patch().into();
                return;
            };
            if let Body::Edit { into: into @ Some(_), .. } = &mut p.body {
                let d = into.clone().unwrap_or_default();
                match filed.get(&d) {
                    Some(first) => {
                        *into = None;
                        p.note = Some(format!("The tags change, but the album stays where it is: {first} is filed into {d} first."));
                    }
                    None => {
                        filed.insert(d, p.title.clone());
                    }
                }
            }
            applicable += usize::from(p.applicable);
            let html = PlannedView { p: &p, root: &root, slot: &slot }.draw();
            yield insert(&format!("#{slot}-pv-albums"), ElementPatchMode::Append, &html);
        }
        yield Progress {
            slot: &slot,
            working: false,
            words: format!("{applicable} of {shown} would change."),
        }
        .draw()
        .patch()
        .into();
        yield ApplyRow { slot: &slot, action: (applicable > 0).then_some(action) }.draw().patch().into();
    })
    .into_response())
}

/// How far a preview has got, and then what it found.
#[derive(Template)]
#[template(path = "library/progress.html")]
struct Progress<'a> {
    slot: &'a str,
    working: bool,
    words: String,
}

/// A preview's last row: its apply, when anything applies, with the count of
/// what is ticked beside it, and cancel.
#[derive(Template)]
#[template(path = "library/apply.html")]
struct ApplyRow<'a> {
    slot: &'a str,
    action: Option<Action>,
}

impl ApplyRow<'_> {
    fn dismiss(&self) -> String {
        Dismiss::at(self.slot, Part::Preview).to_string()
    }
}

/// What the form chose: a release (picked or pasted) for re-tagging a
/// single album, or typed tags for an edit, from the album's form or the
/// form for several.
async fn ask(
    s: &UiState,
    action: Action,
    form: &[(String, String)],
    rows: &[Row],
) -> anyhow::Result<Ask> {
    let one = || match rows {
        [row] => Ok(row.album.path.as_str()),
        _ => Err(anyhow::anyhow!("one album at a time")),
    };
    match action {
        Action::Reimport => {
            let release = match field(form, "pasted") {
                Some(p) => Some(s.app.library.release_from(one()?, p).await?),
                None => field(form, "release").map(str::to_string),
            };
            if release.is_none() && field(form, "named").is_some() {
                anyhow::bail!("Paste a release link, or find releases and pick one.");
            }
            if let Some(r) = &release {
                s.app.jobs.check_release(r)?;
                one()?;
            }
            Ok(Ask {
                release,
                ..Default::default()
            })
        }
        Action::Edit if field(form, "batch").is_some() => {
            let mut edits = HashMap::new();
            for row in rows {
                let path = &row.album.path;
                let tracks = s.app.library.tracks(path).await?;
                edits.insert(path.clone(), (batch_edits_from(&tracks, form)?, tracks));
            }
            Ok(Ask {
                edits,
                ..Default::default()
            })
        }
        Action::Edit => {
            let path = one()?;
            let tracks = s.app.library.tracks(path).await?;
            Ok(Ask {
                edits: HashMap::from([(path.to_string(), (edits_from(&tracks, form)?, tracks))]),
                ..Default::default()
            })
        }
        Action::SetArt => {
            one()?;
            let choice = ArtChoice::from_form(form)
                .ok_or_else(|| anyhow::anyhow!("choose an image file or give its URL"))?;
            if !choice.embed && !choice.file {
                anyhow::bail!("tick where the art goes: embedded, a cover file, or both");
            }
            let image = stashed(&s.art, &choice.token)
                .ok_or_else(|| anyhow::anyhow!("that image is no longer held; choose it again"))?;
            Ok(Ask {
                art: Some((choice, image)),
                ..Default::default()
            })
        }
        _ => Ok(Ask::default()),
    }
}
