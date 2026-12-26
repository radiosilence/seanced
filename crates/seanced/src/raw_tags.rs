//! Every tag a file carries, under the names the file itself uses. Each
//! format is read through its own type: lofty's generic tag renames what it
//! recognises and hides what it does not.

use std::collections::BTreeMap;
use std::io::{Seek, SeekFrom};
use std::path::Path;

use lofty::ape::ApeTag;
use lofty::config::{GlobalOptions, ParseOptions, apply_global_options};
use lofty::file::{AudioFile, FileType};
use lofty::id3::v1::{GENRES, Id3v1Tag};
use lofty::id3::v2::{Frame, Id3v2Tag};
use lofty::iff::aiff::AiffTextChunks;
use lofty::iff::wav::RiffInfoList;
use lofty::mp4::{AtomData, AtomIdent, Ilst};
use lofty::ogg::tag::VorbisComments;
use lofty::tag::{ItemValue, Tag};

/// Each value a tag name holds, in the file's order.
type Values = BTreeMap<String, Vec<String>>;

/// The tag names and values of each kind of tag in the file.
pub type RawTags = BTreeMap<&'static str, Values>;

/// The allocation cap sift reads with: lofty's own refuses a file whose
/// comments hold large art.
const ALLOCATION_LIMIT: usize = 256 << 20;

/// Read every tag in the file at `path`. Blocks on the disk.
pub fn read(path: &Path) -> anyhow::Result<RawTags> {
    // lofty keeps the cap for each thread.
    apply_global_options(GlobalOptions::new().allocation_limit(ALLOCATION_LIMIT));
    // A corrupt tag can panic inside the parser.
    std::panic::catch_unwind(|| read_inner(path))
        .unwrap_or_else(|_| anyhow::bail!("the file's tags could not be parsed"))
}

fn read_inner(path: &Path) -> anyhow::Result<RawTags> {
    let probe = lofty::probe::Probe::open(path)?.guess_file_type()?;
    let kind = probe
        .file_type()
        .ok_or_else(|| anyhow::anyhow!("not a kind of audio file whose tags can be read"))?;
    let mut f = probe.into_inner();
    f.seek(SeekFrom::Start(0))?;
    let f = &mut f;
    let opts = ParseOptions::new()
        .read_cover_art(false)
        .read_properties(false)
        // Off, `TRACKNUMBER=01/12` stays as written. ID3v2 keeps it, so that
        // its frames go by their version 2.4 names whatever the file's.
        .implicit_conversions(!matches!(
            kind,
            FileType::Flac | FileType::Vorbis | FileType::Opus | FileType::Speex | FileType::Mp4
        ));

    let mut out = RawTags::new();
    let mut put = |kind, values: Option<Values>| {
        if let Some(values) = values.filter(|v| !v.is_empty()) {
            out.insert(kind, values);
        }
    };
    match kind {
        FileType::Flac => {
            let f = lofty::flac::FlacFile::read_from(f, opts)?;
            put("VorbisComments", f.vorbis_comments().map(vorbis));
            put("ID3v2", f.id3v2().map(id3v2));
        }
        FileType::Vorbis => {
            let f = lofty::ogg::VorbisFile::read_from(f, opts)?;
            put("VorbisComments", Some(vorbis(f.vorbis_comments())));
        }
        FileType::Opus => {
            let f = lofty::ogg::OpusFile::read_from(f, opts)?;
            put("VorbisComments", Some(vorbis(f.vorbis_comments())));
        }
        FileType::Speex => {
            let f = lofty::ogg::SpeexFile::read_from(f, opts)?;
            put("VorbisComments", Some(vorbis(f.vorbis_comments())));
        }
        FileType::Mpeg => {
            let f = lofty::mpeg::MpegFile::read_from(f, opts)?;
            put("ID3v2", f.id3v2().map(id3v2));
            put("ID3v1", f.id3v1().map(id3v1));
            put("APE", f.ape().map(ape));
            put("Lyrics3", f.lyrics3().cloned().map(|t| generic(&t.into())));
            put(
                "Lyrics3v2",
                f.lyrics3v2().cloned().map(|t| generic(&t.into())),
            );
        }
        FileType::Aac => {
            let f = lofty::aac::AacFile::read_from(f, opts)?;
            put("ID3v2", f.id3v2().map(id3v2));
            put("ID3v1", f.id3v1().map(id3v1));
        }
        FileType::Mp4 => {
            let f = lofty::mp4::Mp4File::read_from(f, opts)?;
            put("MP4", f.ilst().map(mp4));
        }
        FileType::Wav => {
            let f = lofty::iff::wav::WavFile::read_from(f, opts)?;
            put("ID3v2", f.id3v2().map(id3v2));
            put("RIFF INFO", f.riff_info().map(riff));
        }
        FileType::Aiff => {
            let f = lofty::iff::aiff::AiffFile::read_from(f, opts)?;
            put("ID3v2", f.id3v2().map(id3v2));
            put("AIFF text", f.text_chunks().map(aiff));
        }
        FileType::Ape => {
            let f = lofty::ape::ApeFile::read_from(f, opts)?;
            put("APE", f.ape().map(ape));
            put("ID3v2", f.id3v2().map(id3v2));
            put("ID3v1", f.id3v1().map(id3v1));
        }
        FileType::WavPack => {
            let f = lofty::wavpack::WavPackFile::read_from(f, opts)?;
            put("APE", f.ape().map(ape));
            put("ID3v1", f.id3v1().map(id3v1));
        }
        other => anyhow::bail!("the tags of {other:?} files cannot be read"),
    }
    Ok(out)
}

fn collect(items: impl IntoIterator<Item = (String, String)>) -> Values {
    let mut out = Values::new();
    for (key, value) in items {
        out.entry(key).or_default().push(value);
    }
    out
}

/// Bytes as text when they are text, else how many there are.
fn bytes(data: &[u8]) -> String {
    let trimmed = data.strip_suffix(&[0]).unwrap_or(data);
    match std::str::from_utf8(trimmed) {
        Ok(s) if !s.chars().any(|c| c.is_control() && !c.is_whitespace()) => s.to_string(),
        _ => format!("<{} bytes>", data.len()),
    }
}

fn vorbis(tag: &VorbisComments) -> Values {
    collect(tag.items().map(|(k, v)| (k.to_string(), v.to_string())))
}

fn riff(tag: &RiffInfoList) -> Values {
    collect(tag.into_iter().map(|(k, v)| (k.to_string(), v.to_string())))
}

fn ape(tag: &ApeTag) -> Values {
    collect(tag.into_iter().flat_map(|item| {
        let values: Vec<String> = match item.value() {
            ItemValue::Text(v) => v.split('\0').map(str::to_string).collect(),
            ItemValue::Locator(v) => vec![v.clone()],
            ItemValue::Binary(v) => vec![format!("<{} bytes>", v.len())],
        };
        values.into_iter().map(|v| (item.key().to_string(), v))
    }))
}

fn mp4(tag: &Ilst) -> Values {
    collect(tag.into_iter().flat_map(|atom| {
        let key: String = match atom.ident() {
            // Latin-1, for the © many begin with.
            AtomIdent::Fourcc(id) => id.iter().map(|&b| char::from(b)).collect(),
            AtomIdent::Freeform { mean, name } => format!("----:{mean}:{name}"),
        };
        let genre = matches!(atom.ident(), AtomIdent::Fourcc(id) if id == b"gnre");
        let pair = matches!(atom.ident(), AtomIdent::Fourcc(id) if id == b"trkn" || id == b"disk");
        atom.data()
            .filter_map(|d| {
                Some(match d {
                    AtomData::UTF8(v) | AtomData::UTF16(v) => v.clone(),
                    AtomData::SignedInteger(n) => n.to_string(),
                    AtomData::UnsignedInteger(n) => n.to_string(),
                    AtomData::Bool(b) => b.to_string(),
                    AtomData::Picture(_) => return None,
                    // The number and the total, as big-endian 16-bit words
                    // after an empty one.
                    AtomData::Unknown { data, .. } if pair && data.len() >= 6 => {
                        let word = |i| u16::from_be_bytes([data[i], data[i + 1]]);
                        format!("{}/{}", word(2), word(4))
                    }
                    // An ID3v1 genre, counted from one.
                    AtomData::Unknown { data, .. } if genre && data.len() == 2 => {
                        let n = u16::from_be_bytes([data[0], data[1]]);
                        usize::from(n)
                            .checked_sub(1)
                            .and_then(|i| GENRES.get(i))
                            .map_or_else(|| n.to_string(), |name| name.to_string())
                    }
                    AtomData::Unknown { data, .. } => bytes(data),
                })
            })
            .map(|v| (key.clone(), v))
            .collect::<Vec<_>>()
    }))
}

/// Frames that share an id are told apart by what describes each:
/// `TXXX:MusicBrainz Album Id`, `COMM:eng:description`.
fn id3v2(tag: &Id3v2Tag) -> Values {
    // ID3v2.4 puts a zero byte between the values of one frame.
    let split = |v: &str| -> Vec<String> { v.split('\0').map(str::to_string).collect() };
    collect(tag.into_iter().flat_map(|frame| {
        let id = frame.id_str();
        let described = |what: &str| match what {
            "" => id.to_string(),
            _ => format!("{id}:{what}"),
        };
        let in_language = |lang: &[u8; 3], what: &str| {
            let lang = String::from_utf8_lossy(lang);
            match what {
                "" => format!("{id}:{lang}"),
                _ => format!("{id}:{lang}:{what}"),
            }
        };
        let (key, values) = match frame {
            Frame::Text(f) => (id.to_string(), split(&f.value)),
            Frame::UserText(f) => (described(&f.description), split(&f.content)),
            Frame::Comment(f) => (in_language(&f.language, &f.description), split(&f.content)),
            Frame::UnsynchronizedText(f) => (
                in_language(&f.language, &f.description),
                vec![f.content.to_string()],
            ),
            Frame::Url(f) => (id.to_string(), vec![f.url().to_string()]),
            Frame::UserUrl(f) => (described(&f.description), vec![f.content.to_string()]),
            Frame::Timestamp(f) => (id.to_string(), vec![f.timestamp.to_string()]),
            Frame::KeyValue(f) => (
                id.to_string(),
                f.key_value_pairs
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect(),
            ),
            Frame::UniqueFileIdentifier(f) => (described(&f.owner), vec![bytes(&f.identifier)]),
            Frame::Private(f) => (described(&f.owner), vec![bytes(&f.private_data)]),
            Frame::Popularimeter(f) => (
                described(&f.email),
                vec![format!("rating {}, played {}", f.rating, f.counter)],
            ),
            Frame::Ownership(f) => (
                id.to_string(),
                vec![format!(
                    "{} on {} from {}",
                    f.price_paid, f.date_of_purchase, f.seller
                )],
            ),
            Frame::Chapter(f) => (
                described(&f.id),
                vec![format!("{}-{} ms", f.times.start, f.times.end)],
            ),
            Frame::TableOfContents(f) => (
                described(&f.id),
                f.entries.iter().map(|e| e.to_string()).collect(),
            ),
            Frame::RelativeVolumeAdjustment(f) => (
                described(&f.identification),
                vec![format!("{:?}", f.channels)],
            ),
            Frame::EventTimingCodes(f) => (id.to_string(), vec![format!("{:?}", f.events)]),
            Frame::Binary(f) => (id.to_string(), vec![format!("<{} bytes>", f.data.len())]),
            // Cover art, which `albumArt` reads.
            Frame::Picture(_) => (id.to_string(), Vec::new()),
            // The enum is open to new kinds of frame.
            _ => (id.to_string(), vec!["<not read>".to_string()]),
        };
        values.into_iter().map(move |v| (key.clone(), v))
    }))
}

fn id3v1(tag: &Id3v1Tag) -> Values {
    let genre = tag.genre.map(|g| {
        GENRES
            .get(usize::from(g))
            .map_or_else(|| g.to_string(), |name| name.to_string())
    });
    collect(
        [
            ("title", tag.title.clone()),
            ("artist", tag.artist.clone()),
            ("album", tag.album.clone()),
            ("year", tag.year.map(|y| y.to_string())),
            ("comment", tag.comment.clone()),
            ("track", tag.track_number.map(|t| t.to_string())),
            ("genre", genre),
        ]
        .into_iter()
        .filter_map(|(k, v)| Some((k.to_string(), v?))),
    )
}

fn aiff(tag: &AiffTextChunks) -> Values {
    let single = [
        ("NAME", &tag.name),
        ("AUTH", &tag.author),
        ("(c) ", &tag.copyright),
    ]
    .into_iter()
    .filter_map(|(k, v)| Some((k, v.clone()?)));
    let annotations = tag
        .annotations
        .iter()
        .flatten()
        .map(|v| ("ANNO", v.clone()));
    let comments = tag
        .comments
        .iter()
        .flatten()
        .map(|c| ("COMT", c.text.clone()));
    collect(
        single
            .chain(annotations)
            .chain(comments)
            .map(|(k, v)| (k.to_string(), v)),
    )
}

/// A tag whose fields have fixed meanings and no names of their own.
fn generic(tag: &Tag) -> Values {
    collect(tag.items().filter_map(|i| {
        let value = i.value().text()?;
        Some((format!("{:?}", i.key()), value.to_string()))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::config::WriteOptions;
    use lofty::id3::v2::{BinaryFrame, ExtendedTextFrame, FrameId};
    use lofty::mp4::Atom;
    use lofty::tag::{Accessor, TagExt};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("seanced-raw-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn a_flacs_comments_keep_their_names_and_every_value() {
        let wav = scratch("a.wav");
        crate::flac::tests::wav(&wav, 16, 2, 4410);
        let path = crate::flac::tests::compress(&wav).unwrap().unwrap();
        let mut tag = VorbisComments::default();
        for (k, v) in [
            ("ALBUM ARTIST", "Burial"),
            ("RELEASETYPE", "ep"),
            ("RELEASETYPE", "remix"),
            ("MY_OWN_TAG", "kept"),
            ("TRACKNUMBER", "01/12"),
        ] {
            tag.push(k.into(), v.into());
        }
        tag.save_to_path(&path, WriteOptions::default()).unwrap();

        let raw = read(&path).unwrap();
        let tags = &raw["VorbisComments"];
        assert_eq!(tags["ALBUM ARTIST"], ["Burial"]);
        assert_eq!(tags["RELEASETYPE"], ["ep", "remix"]);
        assert_eq!(tags["MY_OWN_TAG"], ["kept"]);
        assert_eq!(tags["TRACKNUMBER"], ["01/12"]);
        assert!(!tags.contains_key("TRACKTOTAL"));
    }

    #[test]
    fn id3_frames_are_told_apart_and_binary_is_only_measured() {
        let path = scratch("a.wav");
        crate::flac::tests::wav(&path, 16, 2, 4410);
        let mut tag = Id3v2Tag::default();
        tag.set_title("Archangel".into());
        tag.insert(Frame::UserText(ExtendedTextFrame::new(
            lofty::TextEncoding::UTF8,
            "MusicBrainz Album Type".to_string(),
            "ep\0remix".to_string(),
        )));
        tag.insert(Frame::Binary(BinaryFrame::new(
            FrameId::new("GEOB").unwrap(),
            vec![0u8, 1, 2, 255],
        )));
        tag.save_to_path(&path, WriteOptions::default()).unwrap();

        let raw = read(&path).unwrap();
        let tags = &raw["ID3v2"];
        assert_eq!(tags["TIT2"], ["Archangel"]);
        assert_eq!(tags["TXXX:MusicBrainz Album Type"], ["ep", "remix"]);
        assert_eq!(tags["GEOB"], ["<4 bytes>"]);
    }

    #[test]
    fn mp4_atoms_carry_their_own_names() {
        let path = scratch("a.m4a");
        std::fs::write(&path, include_bytes!("../fixtures/aac.m4a")).unwrap();
        let mut tag = Ilst::default();
        tag.set_title("Archangel".into());
        tag.set_track(2);
        tag.set_track_total(13);
        tag.insert(Atom::new(
            AtomIdent::Freeform {
                mean: "com.apple.iTunes".into(),
                name: "MY_OWN_TAG".into(),
            },
            AtomData::UTF8("kept".into()),
        ));
        tag.save_to_path(&path, WriteOptions::default()).unwrap();

        let raw = read(&path).unwrap();
        let tags = &raw["MP4"];
        assert_eq!(tags["©nam"], ["Archangel"]);
        assert_eq!(tags["trkn"], ["2/13"]);
        assert_eq!(tags["----:com.apple.iTunes:MY_OWN_TAG"], ["kept"]);
    }

    #[test]
    fn a_file_that_is_not_audio_is_an_error() {
        let path = scratch("a.flac");
        std::fs::write(&path, b"not audio").unwrap();
        assert!(read(&path).is_err());
    }
}
