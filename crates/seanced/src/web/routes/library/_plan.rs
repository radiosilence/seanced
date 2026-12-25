//! What an action would do to one album, and what the preview shows of it.

use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use koan_kit_web as kit;

use super::_actions::apply::Apply;
use super::_album::title_of;
use super::_reads::art::small;
use crate::art::{ArtRemoved, ArtSet, Image};
use crate::library::{CreditWrite, Preview as Refiled, TagEdits, by_path};
use crate::web::UiState;
use crate::web::state::library::action::{Action, ArtChoice};
use crate::web::state::library::shelf::{Dup, Row};
use crate::web::state::library::{key, rel};

/// What the person chose for a single album beyond ticking it: the
/// release to re-tag from, or the tags they typed.
#[derive(Default)]
pub(super) struct Ask {
    pub(super) release: Option<String>,
    /// The tags typed for each album, by path, and its files as they were
    /// read to compare them.
    pub(super) edits: HashMap<String, (TagEdits, Vec<sift::meta::Track>)>,
    /// The image previewed as new art, and where it goes.
    pub(super) art: Option<(ArtChoice, Arc<Image>)>,
}

/// One album in a preview: what applying would do to it.
pub(super) struct Planned {
    key: String,
    path: String,
    cover: kit::Artwork<'static>,
    pub(super) title: String,
    /// Whether applying would do anything to it at all.
    pub(super) applicable: bool,
    /// Ticked to begin with: applicable, and nothing that wants a look.
    ticked: bool,
    /// Why it would be left alone, or what to check.
    pub(super) note: Option<String>,
    /// Sent with the album when applying: the release a re-import applies,
    /// the copy a spare is a spare of.
    with: Option<String>,
    pub(super) body: Body,
}

pub(super) enum Body {
    Nothing,
    Refile {
        change: &'static str,
        into: Option<String>,
        moves: Vec<(String, String)>,
    },
    Credit(Vec<CreditWrite>),
    Enrich {
        credits: Vec<CreditWrite>,
        genres: Vec<String>,
        types: Vec<String>,
        lyrics: Vec<Lyric>,
    },
    Reimport {
        release: Box<sift::Candidate>,
        files: Vec<FileChanges>,
        missing: Vec<String>,
        untouched: Vec<String>,
        /// Every file's front cover is replaced.
        cover: bool,
        companions: Vec<Companion>,
    },
    Edit {
        files: Vec<FileChanges>,
        into: Option<String>,
    },
    Bin {
        to: String,
        keep: String,
        reason: String,
    },
    RemoveArt(ArtRemoved),
    SetArt {
        set: ArtSet,
        token: String,
    },
}

/// A file beside the tracks that follows the album to its new directory,
/// or stays because something is already there.
pub(super) struct Companion {
    file: String,
    to: String,
    stays: bool,
}

/// One file in a re-tag or an edit: the fields that change, and where it
/// goes when it moves.
pub(super) struct FileChanges {
    file: String,
    to: Option<String>,
    changes: Vec<sift::meta::TagChange>,
}

impl FileChanges {
    fn of(
        root: &str,
        from: &std::path::Path,
        to: &std::path::Path,
        changes: Vec<sift::meta::TagChange>,
    ) -> Self {
        let name = |p: &std::path::Path| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        Self {
            file: name(from),
            to: (from != to).then(|| {
                if from.parent() == to.parent() {
                    name(to)
                } else {
                    rel(root, &to.to_string_lossy()).to_string()
                }
            }),
            changes,
        }
    }
}

pub(in crate::web) struct Lyric {
    pub(in crate::web) file: String,
    pub(in crate::web) synced: bool,
    pub(in crate::web) lines: usize,
    pub(in crate::web) first: String,
}

impl Lyric {
    pub(in crate::web) fn of(l: &sift::PlannedLyrics) -> Self {
        let text: Vec<&str> = l
            .text
            .lines()
            .map(|line| {
                // LRC timestamps: "[01:02.03] words".
                let mut s = line.trim();
                while s.starts_with('[')
                    && let Some(end) = s.find(']')
                {
                    s = s[end + 1..].trim_start();
                }
                s
            })
            .filter(|s| !s.is_empty())
            .collect();
        Self {
            file: l
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            synced: l.synced,
            lines: text.len(),
            first: text.first().map(|s| s.to_string()).unwrap_or_default(),
        }
    }
}

#[derive(Template)]
#[template(path = "library/planned.html")]
pub(super) struct PlannedView<'a> {
    pub(super) p: &'a Planned,
    pub(super) root: &'a str,
    pub(super) slot: &'a str,
}

impl PlannedView<'_> {
    /// The album's cover, but in its own row, which has it already. A row with nothing to apply has no box, so what comes
    /// first in it is indented to line up with those that do.
    fn cover(&self) -> Option<kit::Artwork<'static>> {
        let cover = self.p.cover.clone().class("size-10 flex-none");
        let cover = if self.p.applicable {
            cover
        } else {
            cover.class("ml-6")
        };
        (self.slot == "lib").then_some(cover)
    }
    fn place(&self) -> &'static str {
        if self.p.applicable || self.slot == "lib" {
            "min-w-0 flex-1"
        } else {
            "min-w-0 flex-1 pl-6"
        }
    }
    fn rel<'b>(&self, p: &'b str) -> &'b str {
        rel(self.root, p)
    }
    /// Files whose tags change.
    fn changed(&self, files: &[FileChanges]) -> usize {
        files.iter().filter(|f| !f.changes.is_empty()).count()
    }
    fn moving(&self, files: &[FileChanges]) -> bool {
        files.iter().any(|f| f.to.is_some())
    }
    fn label<'b>(&self, field: &'b str) -> &'b str {
        field_label(field)
    }
}

/// A tag field in a list of changes, by the name the album's tag table
/// and the edit form give it.
fn field_label(field: &str) -> &str {
    match field {
        "title" => "title",
        "artist" => "artist",
        "artists" => "artists",
        "album" => "album",
        "albumartist" => "album artist",
        "albumartists" => "album artists",
        "track" => "track",
        "tracktotal" => "tracks",
        "disc" => "disc",
        "disctotal" => "discs",
        "date" | "year" => "date",
        "original_date" => "original date",
        "genre" => "genre",
        "label" => "label",
        "catalognum" => "catalogue number",
        "country" => "country",
        "media" => "media",
        "comp" => "compilation",
        "albumtypes" => "release type",
        "mb_albumid" => "MusicBrainz release",
        "mb_releasegroupid" => "MusicBrainz release group",
        "mb_trackid" => "MusicBrainz recording",
        "mb_releasetrackid" => "MusicBrainz track",
        "mb_artistids" => "MusicBrainz artists",
        "mb_albumartistids" => "MusicBrainz album artists",
        other => other,
    }
}

/// Work out what `action` would do to one album, changing nothing.
pub(super) async fn plan_one(
    s: &UiState,
    action: Action,
    row: &Row,
    known: &sift::credits::Known,
    ask: &Ask,
) -> Planned {
    let library = &s.app.library;
    let root = library.root_text();
    let path = row.album.path.clone();
    let mut p = Planned {
        key: key(&path),
        cover: small(&path, row.art),
        title: title_of(&row.album),
        path: path.clone(),
        applicable: false,
        ticked: false,
        note: None,
        with: None,
        body: Body::Nothing,
    };
    let result: anyhow::Result<()> = async {
        match action {
            Action::Refile => match library.preview(&by_path([path.as_str()])).await? {
                Some(Refiled::Moves(moves)) => {
                    let dirs: std::collections::HashSet<_> =
                        moves.iter().map(|(_, to)| to.parent()).collect();
                    let one_dir = dirs.len() == 1;
                    let name = |f: &std::path::Path| {
                        if one_dir {
                            f.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned()
                        } else {
                            rel(&root, &f.to_string_lossy()).to_string()
                        }
                    };
                    p.body = Body::Refile {
                        change: row.refile().map_or("", |(c, _)| c.label()),
                        into: moves
                            .first()
                            .and_then(|(_, to)| to.parent())
                            .filter(|_| one_dir)
                            .map(|d| rel(&root, &d.to_string_lossy()).to_string()),
                        moves: moves.iter().map(|(f, t)| (name(f), name(t))).collect(),
                    };
                    p.applicable = true;
                    p.ticked = true;
                }
                Some(Refiled::Refused(why)) => {
                    p.note = Some(format!(
                        "Left where it is: {}",
                        why.replace(&format!("{root}/"), "")
                    ))
                }
                Some(Refiled::InPlace) => p.note = Some("Already where the rules file it.".into()),
                None => p.note = Some("No longer in the library.".into()),
            },
            Action::Credit => {
                let plan = library
                    .credit_plan(&by_path([path.as_str()]), known)
                    .await?;
                match plan.into_iter().next() {
                    Some(c) if !c.planned.is_empty() => {
                        p.applicable = true;
                        p.ticked = true;
                        p.note = (!c.problems.is_empty()).then(|| c.problems.join("; "));
                        p.body = Body::Credit(c.planned);
                    }
                    Some(c) => p.note = Some(c.problems.join("; ")),
                    None => {
                        p.note = Some(
                            "Nothing to credit: already credited, one artist, or a credit neither a release nor the library's artists split. Type the separator its artists are joined by to split on it."
                                .into(),
                        )
                    }
                }
            }
            Action::Enrich => {
                let plan = library.enrich_plan(&path, known).await?;
                p.applicable = true;
                p.ticked = true;
                p.note = (!plan.problems.is_empty()).then(|| plan.problems.join("; "));
                p.body = Body::Enrich {
                    credits: plan.credits.files.iter().map(CreditWrite::from).collect(),
                    genres: plan.genres.clone(),
                    types: plan.release_types.clone(),
                    lyrics: plan.lyrics.iter().map(Lyric::of).collect(),
                };
            }
            Action::Reimport => {
                // The release the person chose, or the closest MusicBrainz
                // has, with why the tagger would not take it on its own.
                let (release, review) = match &ask.release {
                    Some(id) => (Some(id.clone()), None),
                    None => {
                        let r = library.rematch(&path).await?;
                        (r.best.map(|b| b.release.id), r.review)
                    }
                };
                let Some(release) = release else {
                    p.note = Some("No release found on MusicBrainz. Paste one from the album's page.".into());
                    return Ok(());
                };
                let plan = library.retag_plan(&path, &release).await?;
                let changes = plan.files.iter().filter(|f| !f.changes.is_empty() || f.to.as_ref().is_some_and(|to| *to != f.path)).count();
                p.applicable = plan.refused.is_none() && changes > 0;
                p.ticked = p.applicable && review.is_none();
                p.note = match (&plan.refused, review, changes) {
                    (Some(why), _, _) => Some(format!("Would be refused: {}", why.replace(&format!("{root}/"), ""))),
                    _ if plan.comparison.release.tracks == 0 => {
                        Some("This release has no tracklist on its site, so there is nothing to tag these files from. Add its tracks there, or pick another release.".into())
                    }
                    _ if plan.files.is_empty() => Some("None of these files match a track of this release.".into()),
                    (None, _, 0) => Some("The files already carry this release's tags, where it files them.".into()),
                    (None, Some(why), _) => Some(format!("The tagger would not match this on its own: {why}.")),
                    (None, None, _) => None,
                };
                p.with = Some(release);
                let c = &plan.comparison;
                p.body = Body::Reimport {
                    release: Box::new(c.release.clone()),
                    files: plan
                        .files
                        .into_iter()
                        .map(|f| {
                            let to = f.to.as_deref().unwrap_or(&f.path);
                            FileChanges::of(&root, &f.path, to, f.changes)
                        })
                        .collect(),
                    missing: c
                        .missing
                        .iter()
                        .map(|m| format!("{}-{} {}", m.disc, m.position, m.title))
                        .collect(),
                    untouched: plan
                        .untouched
                        .iter()
                        .map(|f| f.file_name().unwrap_or_default().to_string_lossy().into_owned())
                        .collect(),
                    cover: plan.cover,
                    companions: plan
                        .companions
                        .iter()
                        .map(|c| Companion {
                            file: c.from.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                            to: rel(&root, &c.to.to_string_lossy()).to_string(),
                            stays: c.stays,
                        })
                        .collect(),
                };
            }
            Action::Edit => {
                let Some((edits, tracks)) = ask.edits.get(&path) else {
                    p.note = Some("No tags typed.".into());
                    return Ok(());
                };
                let plan = library.edit_plan(&path, tracks, edits).await?;
                let moves: HashMap<_, _> = match &plan.refile {
                    Refiled::Moves(m) => m.iter().cloned().collect(),
                    _ => HashMap::new(),
                };
                let files: Vec<FileChanges> = plan
                    .files
                    .into_iter()
                    .map(|(f, changes)| {
                        let to = moves.get(&f).cloned().unwrap_or_else(|| f.clone());
                        FileChanges::of(&root, &f, &to, changes)
                    })
                    .collect();
                p.applicable = files.iter().any(|f| !f.changes.is_empty());
                p.ticked = p.applicable;
                p.note = match &plan.refile {
                    Refiled::Refused(why) => Some(format!(
                        "The tags change, but the album stays where it is: {}",
                        why.replace(&format!("{root}/"), "")
                    )),
                    _ if !p.applicable => Some("Nothing typed differs from the files.".into()),
                    _ => None,
                };
                p.with = serde_json::to_string(edits).ok();
                let into = moves
                    .values()
                    .next()
                    .and_then(|to| to.parent())
                    .map(|d| rel(&root, &d.to_string_lossy()).to_string())
                    .filter(|d| Some(d.as_str()) != std::path::Path::new(&path).strip_prefix(&root).ok().and_then(|p| p.to_str()));
                p.body = Body::Edit { files, into };
            }
            Action::RemoveArt => {
                let r = library
                    .remove_art(std::slice::from_ref(&path), false)
                    .await?
                    .pop()
                    .ok_or_else(|| anyhow::anyhow!("no longer in the library"))?;
                p.applicable = !r.files.is_empty();
                p.ticked = p.applicable;
                p.note = if !p.applicable {
                    Some("No file carries embedded art.".into())
                } else if !r.cover_files.is_empty() {
                    Some(format!(
                        "Players show the cover image in the folder, which stays: {}.",
                        r.cover_files.join(", ")
                    ))
                } else {
                    None
                };
                p.body = Body::RemoveArt(r);
            }
            Action::Convert | Action::Doubles => unreachable!("applied without a preview"),
            Action::SetArt => {
                let Some((choice, image)) = &ask.art else {
                    p.note = Some("No image chosen.".into());
                    return Ok(());
                };
                let set = library.set_art(&path, image, choice.target(), false).await?;
                p.applicable = true;
                p.ticked = true;
                p.note = (!set.kept.is_empty()).then(|| {
                    format!(
                        "Players show the cover image in the folder before embedded art, and it stays: {}. Tick “Cover file” to replace it.",
                        set.kept.join(", ")
                    )
                });
                p.with = serde_json::to_string(choice).ok();
                p.body = Body::SetArt {
                    set,
                    token: choice.token.clone(),
                };
            }
            Action::Bin => {
                let dup = row.marks.as_ref().and_then(|m| m.dup.as_ref());
                match library.bin_destination(&path) {
                    Ok(to) => {
                        p.applicable = true;
                        p.body = Body::Bin {
                            to: to.to_string_lossy().into_owned(),
                            keep: dup.map(|d| d.keep.clone()).unwrap_or_default(),
                            reason: dup.and_then(|d| d.spare.clone()).unwrap_or_default(),
                        };
                        match dup {
                            Some(Dup {
                                keep,
                                spare: Some(_),
                            }) => {
                                p.ticked = true;
                                p.with = Some(keep.clone());
                            }
                            Some(_) => {
                                p.note = Some(
                                    "The copy kept: binning it leaves only the spare.".into(),
                                )
                            }
                            None => {
                                p.note = Some(
                                    "The only copy: binning takes it out of the shares and the player."
                                        .into(),
                                )
                            }
                        }
                    }
                    Err(why) => p.note = Some(format!("Cannot be binned: {why}.")),
                }
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = result {
        p.applicable = false;
        p.ticked = false;
        p.note = Some(format!("{e:#}"));
    }
    p
}
