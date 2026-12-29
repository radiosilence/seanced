//! What can be done to albums of the library.

use crate::art::Target;
use crate::web::field;

/// What can be done to the albums ticked in the list.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(in crate::web) enum Action {
    Refile,
    Credit,
    Enrich,
    Reimport,
    Bin,
    /// The other copies of an album binned, one having been chosen to stay.
    Keep,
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
            "keep" => Self::Keep,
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
            Self::Keep => "keep",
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
            Self::Bin | Self::Keep => "Bin",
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
            Self::Bin | Self::Keep => "Binning",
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
            Self::Bin | Self::Keep => "Binned",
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
            Self::Bin | Self::Keep => {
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
            | Self::Keep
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
