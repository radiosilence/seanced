//! An album open in its row: its files, its art and what can be done to it.

use askama::Template;
use askama_datastar::Html;
use koan_kit_web as kit;

use super::_actions::apply::BinDoubles;
use super::_actions::preview::Preview;
use super::_acts::Acts;
use super::_reads::art::{ArtForm, Cover};
use super::_reads::edit::EditForm;
use super::_reads::releases::Releases;
use super::slot_of;
use crate::library::LibraryAlbum;
use crate::web::state::library::action::Action;
use crate::web::state::library::shelf::{Art, Files, Row, Shelf};
use crate::web::state::library::{key, rel};
use crate::web::{Draw, UiState};

/// An album open in its row.
pub(super) struct Opened {
    pub(super) detail: Html,
    /// What its actions send. The list is a form, and there is no form within
    /// a form, so these stand after it and the buttons name them.
    pub(super) forms: Html,
}

pub(super) fn title_of(a: &LibraryAlbum) -> String {
    match (&a.album_artist, &a.album) {
        (Some(artist), Some(album)) => format!("{artist} — {album}"),
        (None, Some(album)) => album.clone(),
        _ => a.path.rsplit('/').next().unwrap_or_default().to_string(),
    }
}

#[derive(Template)]
#[template(path = "library/album.html")]
struct AlbumView<'a> {
    root: &'a str,
    slot: &'a str,
    row: &'a Row,
    files: &'a Files,
    art: Html,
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
    /// The address of the album's cover, when it has one.
    fn cover(&self) -> Option<String> {
        let read = self.art?;
        let (art, version) = (read.art.as_ref().ok()?, read.cover.as_ref()?);
        Some(Cover::at().path(&art.path).v(version).to_string())
    }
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
    fn acts<'b>(&'b self, form: &'b str) -> Acts<'b> {
        let group = self.slot;
        Acts { form, group }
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
pub(super) async fn opened(s: &UiState, root: &str, row: &Row) -> Opened {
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

/// What stands in an album's row when it cannot be read.
#[derive(Template)]
#[template(path = "library/album_trouble.html")]
struct AlbumTrouble<'a> {
    slot: &'a str,
    error: String,
}
