//! Lossless audio in other formats re-encoded as FLAC before an album is tagged and filed.
//!
//! WAV and AIFF hold the same samples a FLAC does at about twice the size,
//! and their tags are whatever the seller's software wrote: RIFF INFO, an
//! ID3v2 chunk, both or neither, which players read inconsistently. A
//! purchase served as a zip of WAVs is the usual case, but a Soulseek copy
//! in WAV is converted the same way, since nothing about where it came from
//! makes WAV the better way to keep it. ALAC is about a FLAC's size, but its
//! MP4 file keeps an index that a player streaming it needs before it can
//! seek, often at the end of the file; a FLAC seeks from its frames alone.
//!
//! The conversion is lossless and checked: each FLAC is decoded again and its
//! samples' MD5 compared with the one taken from the WAV as it was read, and
//! only then is the original removed. Only integer PCM and ALAC are
//! converted: a WAV can carry a lossy codec and an `.m4a` usually does (AAC),
//! which is never dressed up as FLAC, and a file FLAC cannot hold exactly
//! (floating point, more than 24 bits, more than eight channels) is left as
//! it is too.

use std::collections::{HashMap, HashSet};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use flacenc::component::{BitRepr, Stream};
use flacenc::error::Verify;
use flacenc::source::{Context, Fill, FrameBuf};
use lofty::file::TaggedFileExt;
use lofty::mp4::{AtomData, AtomIdent, Ilst};
use lofty::ogg::tag::VorbisComments;
use lofty::picture::PictureType;
use lofty::tag::{SplitTag, Tag, TagExt, TagType};
use symphonia::core::codecs::audio::well_known::*;
use symphonia::core::codecs::audio::{
    AudioCodecId, AudioCodecParameters, AudioDecoderOptions, VerificationCheck,
};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// The formats that store samples uncompressed.
pub(crate) const UNCOMPRESSED: &[&str] = &["wav", "aiff", "aif"];

/// The extensions ALAC goes by. `.m4a` is more often AAC, so a file is only
/// taken for ALAC once its header says so.
const ALAC: &[&str] = &["m4a", "alac"];

/// Whether the file a track's analysis names may be converted. Integer PCM
/// can still hold a decoded MP3, which no codec check sees; the spectral
/// check does, though a master with a cutoff of its own reads the same. So a
/// track that looks like a lossy source is converted only once a person has
/// decided about the album (`approved`): approved it after the spectrograms,
/// or named its release or filed it by its tags, which a job can only do
/// once past the import's hold. A damaged file is never filed, so is not
/// converted. An upsampled one is lossless samples, if pointless ones.
pub(crate) fn may_convert(track: Option<&crate::analysis::TrackAnalysis>, approved: bool) -> bool {
    track.is_none_or(|t| !t.damaged() && (approved || t.verdict != crate::analysis::Verdict::Lossy))
}

/// What a conversion stopped part way leaves behind, put right: a FLAC being
/// written is removed, and a WAV set aside while its FLAC moved in is put
/// back, or removed if the FLAC made it. Before anything reads the folder,
/// so an import never sees a half-written file or two copies of a track.
pub(crate) fn recover(dir: &Path) {
    for p in walk(dir) {
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(hidden) = name.strip_prefix('.') else {
            continue;
        };
        let done = if let Some(original) = hidden.strip_suffix(PART) {
            let _ = std::fs::remove_file(&p);
            Some(original)
        } else if let Some(original) = hidden.strip_suffix(SET_ASIDE) {
            let original = p.with_file_name(original);
            let made = std::fs::exists(original.with_extension("flac")).unwrap_or(false);
            let _ = if made {
                std::fs::remove_file(&p)
            } else {
                std::fs::rename(&p, &original)
            };
            None
        } else {
            None
        };
        if let Some(original) = done {
            tracing::info!(file = original, "removed a FLAC a stopped conversion left");
        }
    }
}

/// Every file under `dir`, at any depth.
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(e.path());
            } else {
                found.push(e.path());
            }
        }
    }
    found.sort();
    found
}

/// A FLAC being written, `.<name>.flac` + this: hidden, and not an audio
/// extension, so nothing reading the folder takes it for a track, even one
/// a stopped conversion left.
const PART: &str = ".part";
/// A WAV whose FLAC is moving into place, `.<name>.wav` + this.
const SET_ASIDE: &str = ".converted";

/// The files under `dir`, at any depth, that [`convert`] takes:
/// WAV, AIFF and ALAC whose header names a codec FLAC holds exactly. Reads
/// only the headers.
pub(crate) fn candidates(dir: &Path) -> Vec<PathBuf> {
    walk(dir)
        .into_iter()
        .filter(|p| {
            !p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with('.'))
                && source(p)
                && convertible(p)
        })
        .collect()
}

/// Whether `path` is in a format converted: named as a WAV or AIFF, an MP4
/// whose header says it holds ALAC, or a [`bloated`] FLAC.
pub(crate) fn source(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|x| x.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    UNCOMPRESSED.contains(&ext.as_str())
        || (ALAC.contains(&ext.as_str())
            && open(path).is_ok_and(|o| o.params.codec == CODEC_ID_ALAC))
        || (ext == "flac" && bloated(path))
}

/// Whether the FLAC at `path` is well past the size of its samples
/// uncompressed, which a sound encoder never writes: séanced 0.37.0 and
/// earlier made such files of loud 24-bit audio. Their samples are right,
/// but some decoders reject them.
fn bloated(path: &Path) -> bool {
    let (Ok(o), Ok(file)) = (open(path), std::fs::metadata(path)) else {
        return false;
    };
    let (Some(frames), Some(bits), Some(channels)) = (
        o.frames,
        o.params.bits_per_sample,
        o.params.channels.as_ref().map(|c| c.count() as u64),
    ) else {
        return false;
    };
    let samples = frames * channels * u64::from(bits) / 8;
    // Room for the art.
    file.len() > samples + samples / 10 + (4 << 20)
}

/// Whether [`convert`] takes the file at `path`: its header
/// names a codec FLAC holds exactly. Reads only the header.
pub(crate) fn convertible(path: &Path) -> bool {
    open(path).is_ok_and(|o| holdable(&o.params))
}

/// Replace each of `files`, WAV, AIFF, ALAC or [`bloated`] FLAC, with a FLAC
/// of the same samples and tags beside it: all of them, or on an error none.
/// Every FLAC is written under a hidden name and checked before the first
/// original is touched. `done` hears each file's place in `files` as it is
/// checked. The error names every file that would not convert.
pub(crate) async fn convert(files: &[PathBuf], mut done: impl FnMut(usize)) -> Result<()> {
    let mut tasks = tokio::task::JoinSet::new();
    let mut place = HashMap::new();
    let limit = Arc::new(tokio::sync::Semaphore::new(3));
    let mut failed = Vec::new();
    let mut outs = HashSet::new();
    for (i, path) in files.iter().enumerate() {
        if !outs.insert(path.with_extension("flac")) {
            failed.push((i, anyhow!("another file would become the same FLAC")));
            continue;
        }
        let (limit, path) = (limit.clone(), path.clone());
        let task = tasks.spawn(async move {
            let _permit = limit.acquire_owned().await;
            let made = tokio::task::spawn_blocking(move || prepare(&path)).await??;
            made.context("FLAC cannot hold it exactly")
        });
        place.insert(task.id(), i);
    }
    let mut made = Vec::new();
    while let Some(joined) = tasks.join_next_with_id().await {
        let (i, r) = match joined {
            Ok((id, r)) => (place[&id], r),
            Err(e) => (place[&e.id()], Err(e.into())),
        };
        match r {
            Ok(m) => made.push(m),
            Err(e) => failed.push((i, e)),
        }
        done(i);
    }
    if !failed.is_empty() {
        failed.sort_by_key(|(i, _)| *i);
        let why: Vec<String> = failed
            .iter()
            .map(|(i, e)| {
                let name = files[*i].file_name().unwrap_or_default();
                format!("{}: {e:#}", name.to_string_lossy())
            })
            .collect();
        bail!("{}", why.join("; "));
    }
    tokio::task::spawn_blocking(move || swap(&made)).await?
}

/// A FLAC written and checked, waiting beside its original under a hidden
/// name. Dropped before [`swap`] moves it in, it is removed.
struct Made {
    path: PathBuf,
    out: PathBuf,
    part: PathBuf,
    aside: PathBuf,
}

impl Drop for Made {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.part);
    }
}

/// Write and check the FLAC of the file at `path`, leaving the original, or
/// answer None when FLAC cannot hold its samples exactly. Blocking and
/// CPU-bound.
fn prepare(path: &Path) -> Result<Option<Made>> {
    let out = path.with_extension("flac");
    let again = out == path;
    if !again && out.exists() {
        bail!("{} is already there", out.display());
    }
    let name = |p: &Path| -> Result<String> {
        Ok(p.file_name()
            .context("no file name")?
            .to_string_lossy()
            .into_owned())
    };
    let made = Made {
        part: out.with_file_name(format!(".{}{PART}", name(&out)?)),
        aside: path.with_file_name(format!(".{}{SET_ASIDE}", name(path)?)),
        path: path.to_path_buf(),
        out,
    };
    if !encode(path, &made.part)? {
        return Ok(None);
    }
    // The tags go in before the check, so the file checked is the file kept.
    copy_tags(path, &made.part)?;
    verify(&made.part)?;
    anyhow::ensure!(
        !again || md5(path)? == md5(&made.part)?,
        "it does not decode to the samples it was made from"
    );
    Ok(Some(made))
}

/// The MD5 of its samples that the FLAC at `path` states.
fn md5(path: &Path) -> Result<Option<[u8; 16]>> {
    Ok(match open(path)?.params.verification_check {
        Some(VerificationCheck::Md5(sum)) => Some(sum),
        _ => None,
    })
}

/// Move every FLAC of `made` into its original's place, putting all of them
/// back if one will not move.
///
/// At no point does the folder hold both copies of a track under names an
/// import reads, or neither: the original is set aside under a hidden name
/// before the FLAC moves in, and removed once every FLAC has, and
/// [`recover`] finishes or undoes a swap a stop interrupted.
fn swap(made: &[Made]) -> Result<()> {
    for (i, m) in made.iter().enumerate() {
        let moved = std::fs::rename(&m.path, &m.aside)
            .with_context(|| format!("set {} aside", m.path.display()))
            .and_then(|()| {
                std::fs::rename(&m.part, &m.out).with_context(|| {
                    let _ = std::fs::rename(&m.aside, &m.path);
                    format!("move {} into place", m.out.display())
                })
            });
        if let Err(e) = moved {
            for m in &made[..i] {
                let back = std::fs::rename(&m.aside, &m.path);
                if m.out != m.path && back.is_ok() {
                    let _ = std::fs::remove_file(&m.out);
                }
            }
            return Err(e);
        }
    }
    for m in made {
        // Hidden and not audio, so harmless to an import if it stays; the
        // next one's recovery tries again.
        if let Err(e) = std::fs::remove_file(&m.aside) {
            tracing::warn!(file = %m.aside.display(), error = %e, "could not remove a converted original");
        }
    }
    Ok(())
}

/// The PCM converted: integer, whose samples a FLAC holds exactly.
/// A WAV or AIFF is a container, and can carry lossy codecs (μ-law, A-law,
/// ADPCM) whose decoded samples are a guess at a signal; filed as FLAC,
/// they would claim a fidelity they never had. Floating point is lossless
/// but has no FLAC form. Anything not named here is left as it came.
const INTEGER_PCM: &[AudioCodecId] = &[
    CODEC_ID_PCM_S8,
    CODEC_ID_PCM_S8_PLANAR,
    CODEC_ID_PCM_U8,
    CODEC_ID_PCM_U8_PLANAR,
    CODEC_ID_PCM_S16LE,
    CODEC_ID_PCM_S16LE_PLANAR,
    CODEC_ID_PCM_S16BE,
    CODEC_ID_PCM_S16BE_PLANAR,
    CODEC_ID_PCM_U16LE,
    CODEC_ID_PCM_U16LE_PLANAR,
    CODEC_ID_PCM_U16BE,
    CODEC_ID_PCM_U16BE_PLANAR,
    CODEC_ID_PCM_S24LE,
    CODEC_ID_PCM_S24LE_PLANAR,
    CODEC_ID_PCM_S24BE,
    CODEC_ID_PCM_S24BE_PLANAR,
    CODEC_ID_PCM_U24LE,
    CODEC_ID_PCM_U24LE_PLANAR,
    CODEC_ID_PCM_U24BE,
    CODEC_ID_PCM_U24BE_PLANAR,
    // 32-bit integer is lossless too, but past what the encoder takes; the
    // bit-depth check turns it away, and it is named so that holds by one
    // rule rather than two.
    CODEC_ID_PCM_S32LE,
    CODEC_ID_PCM_S32LE_PLANAR,
    CODEC_ID_PCM_S32BE,
    CODEC_ID_PCM_S32BE_PLANAR,
    CODEC_ID_PCM_U32LE,
    CODEC_ID_PCM_U32LE_PLANAR,
    CODEC_ID_PCM_U32BE,
    CODEC_ID_PCM_U32BE_PLANAR,
];

/// An audio file opened for decoding, with its track and parameters.
struct Opened {
    format: Box<dyn FormatReader>,
    track: u32,
    frames: Option<u64>,
    params: AudioCodecParameters,
}

fn open(path: &Path) -> Result<Opened> {
    let src = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(src), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .with_context(|| format!("{} is not audio this build reads", path.display()))?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| anyhow!("no audio track"))?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| anyhow!("no audio parameters"))?
        .clone();
    Ok(Opened {
        track: track.id,
        frames: track.num_frames,
        format,
        params,
    })
}

/// The bits in each sample. Symphonia's MP4 reader states none for ALAC, so
/// its depth comes from the codec's own header: the sixth byte of Apple's
/// `ALACSpecificConfig`, which older files wrap in `frma` and `alac` atoms of
/// twelve bytes each.
fn bit_depth(params: &AudioCodecParameters) -> Option<u32> {
    if params.codec != CODEC_ID_ALAC {
        return params.bits_per_sample;
    }
    let mut config = params.extra_data.as_deref()?;
    for atom in [b"frma", b"alac"] {
        if config.get(4..8) == Some(atom) {
            config = config.get(12..)?;
        }
    }
    config.get(5).map(|&b| b.into())
}

/// Whether FLAC holds these samples exactly: integer PCM, ALAC or FLAC of a depth
/// and channel count the encoder takes. ALAC past stereo is left: some of its
/// layouts (three fronts and a rear) have no FLAC equivalent.
fn holdable(params: &AudioCodecParameters) -> bool {
    let most_channels = match params.codec {
        CODEC_ID_ALAC => 2,
        _ => flacenc::constant::MAX_CHANNELS,
    };
    (matches!(params.codec, CODEC_ID_ALAC | CODEC_ID_FLAC) || INTEGER_PCM.contains(&params.codec))
        && bit_depth(params)
            .is_some_and(|b| (4..=flacenc::constant::MAX_BITS_PER_SAMPLE).contains(&(b as usize)))
        && params
            .channels
            .as_ref()
            .is_some_and(|c| (1..=most_channels).contains(&c.count()))
}

/// Encode `src` into a FLAC at `dst`, a frame at a time, so a long hi-res
/// track never sits whole in memory. False, writing nothing, when FLAC
/// cannot hold the samples exactly.
fn encode(src: &Path, dst: &Path) -> Result<bool> {
    let Opened {
        mut format,
        track,
        params,
        ..
    } = open(src)?;
    let (Some(bits), Some(rate), Some(channels)) = (
        bit_depth(&params),
        params.sample_rate,
        params.channels.as_ref().map(|c| c.count()),
    ) else {
        return Ok(false);
    };
    let bits = bits as usize;
    if !holdable(&params) {
        return Ok(false);
    }
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .context("no decoder for this file")?;

    let mut config = flacenc::config::Encoder::default();
    // flacenc sizes a fixed predictor's output by estimate. Past 16 bits the
    // estimate overflows, and a block of loud audio becomes hundreds of times
    // its size, which some decoders reject. Its linear predictor is measured.
    config.subframe_coding.use_fixed = bits <= 16;
    let config = config
        .into_verified()
        .map_err(|(_, e)| anyhow!("encoder configuration: {e:?}"))?;
    let block = config.block_size;
    let mut stream = Stream::new(rate as usize, channels, bits).map_err(|e| anyhow!("{e:?}"))?;
    stream
        .stream_info_mut()
        .set_block_sizes(block, block)
        .map_err(|e| anyhow!("{e:?}"))?;
    let mut fill = (
        FrameBuf::with_size(channels, block).map_err(|e| anyhow!("{e:?}"))?,
        Context::new(bits, channels),
    );

    let mut out = std::io::BufWriter::new(std::fs::File::create(dst)?);
    // The header is written last, once the length and MD5 are known; it is
    // the same size either way, so its room is kept now.
    let header_len = header(&stream)?.len();
    out.write_all(&vec![0; header_len])?;

    // Symphonia hands every integer format over scaled to the full i32
    // range; FLAC wants the samples at their own width.
    let shift = 32 - bits as u32;
    let low = (1i32 << shift).wrapping_sub(1);
    let mut decoded: Vec<i32> = Vec::new();
    let mut pending: Vec<i32> = Vec::with_capacity(block * channels * 2);
    let mut sink = flacenc::bitsink::ByteSink::new();
    let mut flush = |samples: &[i32], fill: &mut (FrameBuf, Context), stream: &mut Stream| {
        fill.fill_interleaved(samples)
            .map_err(|e| anyhow!("{e:?}"))?;
        let number = fill.1.current_frame_number().unwrap_or(0);
        let frame =
            flacenc::encode_fixed_size_frame(&config, &fill.0, number, stream.stream_info())
                .map_err(|e| anyhow!("{e:?}"))?;
        stream.stream_info_mut().update_frame_info(&frame);
        sink.clear();
        frame.write(&mut sink).map_err(|e| anyhow!("{e:?}"))?;
        out.write_all(sink.as_slice())?;
        anyhow::Ok(())
    };
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            // A WAV's stated length can overrun the file harmlessly. An MP4
            // indexes every packet, so one past the end is audio missing.
            Err(SymError::IoError(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof
                    && params.codec != CODEC_ID_ALAC =>
            {
                break;
            }
            Err(e) => return Err(e.into()),
        };
        if packet.track_id != track {
            continue;
        }
        // A packet that does not decode would be a gap in the FLAC; the
        // file stays as it came and the damage check says what is wrong.
        let audio = decoder.decode(&packet)?;
        audio.copy_to_vec_interleaved(&mut decoded);
        for &s in &decoded {
            if s & low != 0 {
                bail!("samples wider than the {bits} bits the file declares");
            }
            pending.push(s >> shift);
        }
        let whole = pending.len() / (block * channels) * (block * channels);
        for chunk in pending[..whole].chunks_exact(block * channels) {
            flush(chunk, &mut fill, &mut stream)?;
        }
        pending.drain(..whole);
    }
    if !pending.is_empty() {
        flush(&pending, &mut fill, &mut stream)?;
    }
    let (_, context) = fill;
    // Counting frames lowers the minimum block size to the last, short
    // frame's, which marks the stream as one of variable block size and
    // misleads decoders about how its frames are numbered. The reference
    // encoder states the fixed size, as here.
    stream
        .stream_info_mut()
        .set_block_sizes(block, block)
        .map_err(|e| anyhow!("{e:?}"))?;
    stream
        .stream_info_mut()
        .set_md5_digest(&context.md5_digest());
    stream
        .stream_info_mut()
        .set_total_samples(context.total_samples());

    let mut file = out.into_inner().map_err(|e| e.into_error())?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&header(&stream)?)?;
    file.sync_all()?;
    Ok(true)
}

/// The FLAC signature and STREAMINFO block for `stream`, without its frames.
fn header(stream: &Stream) -> Result<Vec<u8>> {
    let mut sink = flacenc::bitsink::ByteSink::new();
    Stream::with_stream_info(stream.stream_info().clone())
        .write(&mut sink)
        .map_err(|e| anyhow!("{e:?}"))?;
    Ok(sink.into_inner())
}

/// Decode the FLAC at `path` whole and check its samples against the MD5
/// its header carries, which was taken from the source as it was read.
fn verify(path: &Path) -> Result<()> {
    let Opened {
        mut format,
        track,
        params,
        ..
    } = open(path)?;
    let mut options = AudioDecoderOptions::default();
    options.verify = true;
    let mut decoder = symphonia::default::get_codecs().make_audio_decoder(&params, &options)?;
    loop {
        match format.next_packet() {
            Ok(Some(p)) if p.track_id == track => {
                decoder.decode(&p)?;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(e) => return Err(e.into()),
        }
    }
    match decoder.finalize().verify_ok {
        Some(true) => Ok(()),
        Some(false) => bail!("the FLAC does not decode to the samples it was made from"),
        None => bail!("the FLAC could not be checked"),
    }
}

/// Carry the tags and pictures of `src` to the FLAC at `dst`. A WAV may
/// hold both an ID3v2 chunk and RIFF INFO; the richer is taken, and the
/// other fills what it lacks. An MP4's freeform atoms that lofty has no
/// generic key for (`DISCOGS_ALBUMID`, anyone's own fields) become comments
/// of the same name.
fn copy_tags(src: &Path, dst: &Path) -> Result<()> {
    let tagged = lofty::probe::Probe::open(src)?.guess_file_type()?.read()?;
    let mut tags: Vec<&Tag> = tagged.tags().iter().collect();
    tags.sort_by_key(|t| std::cmp::Reverse(t.len() + t.pictures().len()));
    let Some((first, rest)) = tags.split_first() else {
        return Ok(());
    };
    let mut tag = (*first).clone();
    for other in rest {
        for item in other.items() {
            if tag.get(item.key()).is_none() {
                tag.push(item.clone());
            }
        }
        if tag.pictures().is_empty() {
            for p in other.pictures() {
                tag.push_picture(p.clone());
            }
        }
    }
    let mut own = Vec::new();
    if tag.tag_type() == TagType::Mp4Ilst {
        let (rest, _) = Ilst::from(tag.clone()).split_tag();
        for atom in &*rest {
            let AtomIdent::Freeform { name, .. } = atom.ident() else {
                continue;
            };
            // iTunes' own (`iTunSMPB`, `iTunNORM`) describe the encoding.
            if name.starts_with("iTun") {
                continue;
            }
            for data in atom.data() {
                if let AtomData::UTF8(v) | AtomData::UTF16(v) = data {
                    own.push((name.to_string(), v.clone()));
                }
            }
        }
        // MP4 has no picture types; its first picture is the cover.
        if let Some(mut cover) = tag.pictures().first().cloned() {
            cover.set_pic_type(PictureType::CoverFront);
            tag.set_picture(0, cover);
        }
    }
    // A remap drops the comments lofty has no generic key for.
    if tag.tag_type() != TagType::VorbisComments {
        tag.re_map(TagType::VorbisComments);
    }
    let mut comments = VorbisComments::from(tag);
    for (key, value) in own {
        if comments.get(&key).is_none() {
            comments.push(key, value);
        }
    }
    comments.save_to_path(dst, lofty::config::WriteOptions::default())?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use lofty::file::AudioFile;
    use lofty::mp4::Atom;
    use lofty::ogg::OggPictureStorage;
    use lofty::tag::{Accessor, ItemKey};

    fn tmp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("seanced-flac-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The file at `path` converted on its own.
    fn compress(path: &Path) -> Result<Option<PathBuf>> {
        let Some(made) = prepare(path)? else {
            return Ok(None);
        };
        let out = made.out.clone();
        swap(&[made])?;
        Ok(Some(out))
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn one_bad_file_leaves_every_original() {
        let dir = tmp();
        wav(&dir.join("01.wav"), 16, 2, 1_000);
        std::fs::write(dir.join("02.wav"), b"not a wav").unwrap();
        wav(&dir.join("03.wav"), 24, 2, 1_000);
        let files = ["01.wav", "02.wav", "03.wav"].map(|n| dir.join(n));
        let before = files.clone().map(|f| std::fs::read(f).unwrap());
        let e = convert(&files, |_| {}).await.unwrap_err().to_string();
        assert!(e.starts_with("02.wav: "), "{e}");
        assert_eq!(names(&dir), ["01.wav", "02.wav", "03.wav"]);
        assert_eq!(files.clone().map(|f| std::fs::read(f).unwrap()), before);

        let sound = [files[0].clone(), files[2].clone()];
        convert(&sound, |_| {}).await.unwrap();
        assert_eq!(names(&dir), ["01.flac", "02.wav", "03.flac"]);
    }

    #[test]
    fn a_swap_that_fails_part_way_is_undone() {
        let dir = tmp();
        let files = ["01.wav", "02.wav"].map(|n| dir.join(n));
        for f in &files {
            wav(f, 16, 2, 1_000);
        }
        let made = files.clone().map(|f| prepare(&f).unwrap().unwrap());
        // The second FLAC is gone before it can move in.
        std::fs::remove_file(&made[1].part).unwrap();
        assert!(swap(&made).is_err());
        drop(made);
        assert_eq!(names(&dir), ["01.wav", "02.wav"]);
    }

    /// A PCM WAV of `frames` frames of noise at `bits` (16 or 24), shaped
    /// so neighbouring samples correlate as music does.
    pub(crate) fn wav(path: &Path, bits: u16, channels: u16, frames: usize) -> Vec<i32> {
        let bytes_per = usize::from(bits / 8);
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut last = vec![0i64; channels.into()];
        let max = (1i64 << (bits - 1)) - 1;
        let mut samples = Vec::new();
        for _ in 0..frames {
            for l in last.iter_mut() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let step = (state % 201) as i64 - 100;
                *l = (*l + step * (max / 30_000).max(1)).clamp(-max, max);
                samples.push(*l as i32);
            }
        }
        let data_len = (samples.len() * bytes_per) as u32;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&44_100u32.to_le_bytes());
        b.extend_from_slice(&(44_100 * u32::from(channels) * u32::from(bits / 8)).to_le_bytes());
        b.extend_from_slice(&(channels * bits / 8).to_le_bytes());
        b.extend_from_slice(&bits.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        for s in &samples {
            b.extend_from_slice(&s.to_le_bytes()[..bytes_per]);
        }
        std::fs::write(path, b).unwrap();
        samples
    }

    /// Every sample of `path`, at its own width.
    fn samples(path: &Path) -> Vec<i32> {
        let Opened {
            mut format,
            track,
            params,
            ..
        } = open(path).unwrap();
        let shift = 32 - bit_depth(&params).unwrap();
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .unwrap();
        let (mut all, mut buf) = (Vec::new(), Vec::<i32>::new());
        while let Ok(Some(p)) = format.next_packet() {
            if p.track_id == track {
                decoder
                    .decode(&p)
                    .unwrap()
                    .copy_to_vec_interleaved(&mut buf);
                all.extend(buf.iter().map(|s| s >> shift));
            }
        }
        all
    }

    #[test]
    fn a_wav_becomes_a_flac_of_the_same_samples() {
        for (bits, channels) in [(16, 2), (24, 2), (16, 1)] {
            let dir = tmp();
            let src = dir.join("01 Track.wav");
            // Not a multiple of the block size, so the last frame is short.
            let written = wav(&src, bits, channels, 44_100 + 777);
            let out = compress(&src).unwrap().unwrap();
            assert_eq!(out, dir.join("01 Track.flac"));
            assert!(!src.exists(), "the WAV is removed");
            assert_eq!(samples(&out), written, "{bits}-bit, {channels} channels");
            let size = std::fs::metadata(&out).unwrap().len();
            assert!(size < (written.len() * usize::from(bits / 8)) as u64);
            assert_eq!(
                std::fs::read_dir(&dir).unwrap().count(),
                1,
                "nothing else is left behind"
            );
        }
    }

    const ALAC_16: &[u8] = include_bytes!("../fixtures/alac-16.m4a");
    const ALAC_24: &[u8] = include_bytes!("../fixtures/alac-24.m4a");
    const AAC: &[u8] = include_bytes!("../fixtures/aac.m4a");

    #[test]
    fn alac_becomes_a_flac_of_the_same_samples() {
        // The MD5 of the samples as ffmpeg decodes them (`-f md5`), which a
        // FLAC's header carries of its own.
        for (file, bits, md5) in [
            (ALAC_16, 16, "3ad89f2731c8485d39af227d7b2f62f8"),
            (ALAC_24, 24, "ffaa0b7d80bbe7230c96975f133f2945"),
        ] {
            let dir = tmp();
            let src = dir.join("01 Track.m4a");
            std::fs::write(&src, file).unwrap();
            let out = compress(&src).unwrap().unwrap();
            assert_eq!(out, dir.join("01 Track.flac"));
            assert!(!src.exists(), "the original is removed");
            let header = std::fs::read(&out).unwrap();
            let sum: String = header[26..42].iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(sum, md5, "{bits}-bit");
            assert_eq!(open(&out).unwrap().params.bits_per_sample, Some(bits));
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        }
    }

    #[test]
    fn an_mp4s_tags_and_art_come_across() {
        let dir = tmp();
        let src = dir.join("a.m4a");
        std::fs::write(&src, ALAC_16).unwrap();
        let freeform = |name: &'static str| AtomIdent::Freeform {
            mean: "com.apple.iTunes".into(),
            name: name.into(),
        };
        let mut ilst = Ilst::default();
        ilst.set_artist("Burial".into());
        ilst.set_title("Archangel".into());
        ilst.set_track(2);
        for (name, value) in [
            ("MusicBrainz Album Id", "mbid"),
            ("DISCOGS_ALBUMID", "1234"),
            ("iTunSMPB", "00000000"),
        ] {
            ilst.insert(Atom::new(freeform(name), AtomData::UTF8(value.into())));
        }
        ilst.insert_picture(
            lofty::picture::Picture::unchecked(vec![0xff, 0xd8, 0xff, 0xe0, 0, 16, b'J', b'F'])
                .build(),
        );
        ilst.save_to_path(&src, lofty::config::WriteOptions::default())
            .unwrap();

        let out = compress(&src).unwrap().unwrap();
        let mut file = std::fs::File::open(&out).unwrap();
        let flac = lofty::flac::FlacFile::read_from(&mut file, Default::default()).unwrap();
        let tag = flac.vorbis_comments().unwrap();
        assert_eq!(tag.artist().as_deref(), Some("Burial"));
        assert_eq!(tag.title().as_deref(), Some("Archangel"));
        assert_eq!(tag.track(), Some(2));
        assert_eq!(tag.get("MUSICBRAINZ_ALBUMID"), Some("mbid"));
        assert_eq!(tag.get("DISCOGS_ALBUMID"), Some("1234"));
        assert_eq!(tag.get("iTunSMPB"), None);
        let art: Vec<_> = flac.pictures().iter().map(|(p, _)| p.pic_type()).collect();
        assert_eq!(art, [PictureType::CoverFront]);
    }

    #[test]
    fn aac_is_never_made_a_flac() {
        let dir = tmp();
        let src = dir.join("a.m4a");
        std::fs::write(&src, AAC).unwrap();
        assert!(!source(&src), "not listed as a file left unconverted");
        assert!(candidates(&dir).is_empty());
        assert_eq!(compress(&src).unwrap(), None);
        assert!(src.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn alac_cut_short_is_kept() {
        let dir = tmp();
        let src = dir.join("a.m4a");
        std::fs::write(&src, &ALAC_16[..ALAC_16.len() * 3 / 4]).unwrap();
        assert!(!candidates(&dir).is_empty(), "the header reads");
        assert!(compress(&src).is_err());
        assert!(src.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn a_bloated_flac_is_made_again() {
        let dir = tmp();
        let src = dir.join("a.wav");
        wav(&src, 24, 2, 44_100);
        let path = compress(&src).unwrap().unwrap();
        let written = samples(&path);
        assert!(!source(&path), "a sound FLAC is left alone");
        let mut comments = VorbisComments::default();
        comments.set_artist("Burial".into());
        comments.push("DISCOGS_ALBUMID".into(), "1234".into());
        comments
            .save_to_path(&path, lofty::config::WriteOptions::default())
            .unwrap();
        // Padding a decoder skips, standing in for frames too large.
        let mut b = std::fs::read(&path).unwrap();
        b.resize(b.len() + (6 << 20), 0);
        std::fs::write(&path, b).unwrap();
        assert_eq!(candidates(&dir), std::slice::from_ref(&path));

        assert_eq!(compress(&path).unwrap(), Some(path.clone()));
        assert!(!source(&path));
        assert_eq!(samples(&path), written);
        let mut file = std::fs::File::open(&path).unwrap();
        let flac = lofty::flac::FlacFile::read_from(&mut file, Default::default()).unwrap();
        let tag = flac.vorbis_comments().unwrap();
        assert_eq!(tag.artist().as_deref(), Some("Burial"));
        assert_eq!(tag.get("DISCOGS_ALBUMID"), Some("1234"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn loud_24_bit_audio_is_no_larger_as_a_flac() {
        let dir = tmp();
        let src = dir.join("loud.wav");
        wav(&src, 24, 2, 44_100);
        // Full-scale noise in both channels, which no predictor follows.
        let mut b = std::fs::read(&src).unwrap();
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        for byte in &mut b[44..] {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *byte = (state >> 32) as u8;
        }
        std::fs::write(&src, &b).unwrap();
        let written = samples(&src);
        let out = compress(&src).unwrap().unwrap();
        assert_eq!(samples(&out), written);
        let size = std::fs::metadata(&out).unwrap().len();
        assert!(size < b.len() as u64 + 8192, "{size} from {}", b.len());
    }

    #[test]
    fn tags_and_art_come_across() {
        let dir = tmp();
        let src = dir.join("a.wav");
        wav(&src, 16, 2, 10_000);
        let mut tagged = lofty::read_from_path(&src).unwrap();
        let mut tag = Tag::new(TagType::Id3v2);
        tag.set_artist("Burial".into());
        tag.set_album("Untrue".into());
        tag.set_title("Archangel".into());
        tag.set_track(2);
        tag.push_picture(
            lofty::picture::Picture::unchecked(vec![0xff, 0xd8, 0xff, 0xe0, 0, 16, b'J', b'F'])
                .build(),
        );
        tagged.insert_tag(tag);
        let mut info = Tag::new(TagType::RiffInfo);
        info.set_genre("Garage".into());
        info.set_title("ignored, the ID3 title is kept".into());
        tagged.insert_tag(info);
        tagged
            .save_to_path(&src, lofty::config::WriteOptions::default())
            .unwrap();

        let out = compress(&src).unwrap().unwrap();
        let flac = lofty::read_from_path(&out).unwrap();
        let tag = flac.primary_tag().unwrap();
        assert_eq!(tag.tag_type(), TagType::VorbisComments);
        assert_eq!(tag.artist().as_deref(), Some("Burial"));
        assert_eq!(tag.album().as_deref(), Some("Untrue"));
        assert_eq!(tag.title().as_deref(), Some("Archangel"));
        assert_eq!(tag.track(), Some(2));
        assert_eq!(tag.get_string(ItemKey::Genre), Some("Garage"));
        assert_eq!(tag.pictures().len(), 1);
    }

    /// A WAV of IEEE floating-point samples, which FLAC cannot hold.
    pub(crate) fn float_wav(path: &Path) {
        let frames = 1000u32;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + frames * 4).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&44_100u32.to_le_bytes());
        b.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&32u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(frames * 4).to_le_bytes());
        for i in 0..frames {
            b.extend_from_slice(&(i as f32 / frames as f32).to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn a_float_wav_is_left_alone() {
        let dir = tmp();
        let src = dir.join("f.wav");
        float_wav(&src);
        assert!(
            candidates(&dir).is_empty(),
            "not held for a conversion that cannot happen"
        );
        assert_eq!(compress(&src).unwrap(), None);
        assert!(src.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn a_lossy_codec_in_a_wav_is_never_made_a_flac() {
        // A-law (6) and μ-law (7): eight bits a sample, companded.
        for format in [6u16, 7] {
            let dir = tmp();
            let src = dir.join("telephone.wav");
            let frames = 8000u32;
            let mut b = Vec::new();
            b.extend_from_slice(b"RIFF");
            b.extend_from_slice(&(38 + 12 + frames).to_le_bytes());
            b.extend_from_slice(b"WAVEfmt ");
            b.extend_from_slice(&18u32.to_le_bytes());
            b.extend_from_slice(&format.to_le_bytes());
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&8000u32.to_le_bytes());
            b.extend_from_slice(&8000u32.to_le_bytes());
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&8u16.to_le_bytes());
            b.extend_from_slice(&0u16.to_le_bytes());
            b.extend_from_slice(b"fact");
            b.extend_from_slice(&4u32.to_le_bytes());
            b.extend_from_slice(&frames.to_le_bytes());
            b.extend_from_slice(b"data");
            b.extend_from_slice(&frames.to_le_bytes());
            b.extend((0..frames).map(|i| (i % 251) as u8));
            std::fs::write(&src, b).unwrap();
            assert_eq!(compress(&src).unwrap(), None, "format {format}");
            assert!(src.exists());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        }
    }

    #[test]
    fn a_file_that_does_not_read_is_kept() {
        let dir = tmp();
        let src = dir.join("junk.wav");
        std::fs::write(&src, b"not a wav at all").unwrap();
        assert!(compress(&src).is_err());
        assert!(src.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn a_lossy_looking_track_converts_only_once_approved() {
        use crate::analysis::{TrackAnalysis, Verdict};
        let track = |verdict| TrackAnalysis {
            verdict,
            decode_errors: 0,
            error: None,
            ..TrackAnalysis::unreadable("01.wav".into(), String::new())
        };
        for v in [
            Verdict::Lossless,
            Verdict::Upsampled,
            Verdict::Uncertain,
            Verdict::Unknown,
        ] {
            assert!(may_convert(Some(&track(v)), false), "{v:?}");
        }
        assert!(may_convert(None, false), "a file the check did not read");
        assert!(!may_convert(Some(&track(Verdict::Lossy)), false));
        assert!(
            may_convert(Some(&track(Verdict::Lossy)), true),
            "a person decided"
        );
        let damaged = TrackAnalysis::unreadable("02.wav".into(), "bad".into());
        assert!(!may_convert(Some(&damaged), true));
    }

    #[test]
    fn a_stopped_conversion_is_put_right() {
        let dir = tmp();
        std::fs::create_dir_all(dir.join("CD2")).unwrap();
        // Stopped while encoding: the half-written FLAC goes, the WAV stays.
        std::fs::write(dir.join(".01.flac.part"), b"half").unwrap();
        std::fs::write(dir.join("01.wav"), b"w1").unwrap();
        // Stopped after setting the WAV aside, before the FLAC moved in.
        std::fs::write(dir.join(".02.flac.part"), b"whole").unwrap();
        std::fs::write(dir.join(".02.wav.converted"), b"w2").unwrap();
        // Stopped after the FLAC moved in, before the WAV was removed.
        std::fs::write(dir.join("CD2/03.flac"), b"f3").unwrap();
        std::fs::write(dir.join("CD2/.03.wav.converted"), b"w3").unwrap();
        recover(&dir);
        let left: Vec<_> = walk(&dir)
            .into_iter()
            .map(|p| p.strip_prefix(&dir).unwrap().to_owned())
            .collect();
        assert_eq!(
            left,
            [
                PathBuf::from("01.wav"),
                PathBuf::from("02.wav"),
                PathBuf::from("CD2/03.flac")
            ]
        );
        assert_eq!(std::fs::read(dir.join("02.wav")).unwrap(), b"w2");
    }

    #[test]
    fn candidates_are_the_files_that_would_convert() {
        let dir = tmp();
        std::fs::create_dir_all(dir.join("CD2")).unwrap();
        wav(&dir.join("01.WAV"), 16, 2, 100);
        wav(&dir.join("CD2/01.wav"), 24, 2, 100);
        wav(&dir.join(".01.wav.converted"), 16, 2, 100);
        for f in ["cover.jpg", "02.flac", "03.wav"] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        let found: Vec<_> = candidates(&dir)
            .into_iter()
            .map(|p| p.strip_prefix(&dir).unwrap().to_owned())
            .collect();
        assert_eq!(
            found,
            [PathBuf::from("01.WAV"), PathBuf::from("CD2/01.wav")]
        );
    }
}
