//! The tags typed into a form, as the changes they make to files.

use crate::library::TagEdits;
use crate::web::field;

/// Album-wide fields the edit form offers, by beets name, with their labels.
pub(super) const ALBUM_FIELDS: &[(&str, &str)] = &[
    ("album", "album"),
    ("albumartist", "album artist"),
    ("date", "date"),
    ("original_date", "original date"),
    ("genre", "genre"),
    ("label", "label"),
    ("catalognum", "catalogue number"),
    ("albumtypes", "release type"),
];

/// The album-wide fields offered for several albums at once: all but the
/// album's title, which no two albums share.
pub(super) fn batch_fields() -> impl Iterator<Item = (&'static str, &'static str)> {
    ALBUM_FIELDS.iter().copied().filter(|(f, _)| *f != "album")
}

/// Fields the edit form offers on each file.
const TRACK_FIELDS: &[&str] = &["disc", "track", "title", "artist"];

/// Of those, the ones that hold a number.
const NUMBERS: &[&str] = &["disc", "track"];

/// MusicBrainz's primary release group types, as Picard writes them. A
/// release group has one at most.
pub(super) const PRIMARY_TYPES: &[&str] = &["album", "single", "ep", "broadcast", "other"];

/// MusicBrainz's secondary release group types, as Picard writes them. Any
/// number of them go with a primary type.
const SECONDARY_TYPES: &[&str] = &[
    "compilation",
    "soundtrack",
    "spokenword",
    "interview",
    "audiobook",
    "audio drama",
    "live",
    "remix",
    "dj-mix",
    "mixtape/street",
    "demo",
    "field recording",
];

/// A value as sift will write it, so one that differs only in spelling or
/// order from what the files hold is not taken for a change. Release types
/// are lower case, "; " between them, the primary type first and then the
/// secondary types in MusicBrainz's order; a type MusicBrainz lacks keeps
/// its place after them.
fn typed_as_written(field: &str, typed: String) -> String {
    if field != "albumtypes" {
        return typed;
    }
    let mut types: Vec<String> = Vec::new();
    for t in typed.split(';').map(|t| t.trim().to_lowercase()) {
        if !t.is_empty() && !types.contains(&t) {
            types.push(t);
        }
    }
    let rank = |t: &String| {
        PRIMARY_TYPES
            .iter()
            .chain(SECONDARY_TYPES)
            .position(|k| k == t)
            .unwrap_or(usize::MAX)
    };
    types.sort_by_key(rank);
    types.join("; ")
}

/// A release type's primary type, when it starts with one.
pub(super) fn primary_type(types: Option<String>) -> Option<String> {
    let types = typed_as_written("albumtypes", types?);
    let first = types.split("; ").next()?;
    PRIMARY_TYPES.contains(&first).then(|| first.to_string())
}

/// The primary type an album's files have, for secondary types chosen with
/// the primary type kept; a file with none takes the others'. Refused when
/// two files have different ones, since one value is written to them all.
fn kept_primary(tracks: &[sift::meta::Track]) -> anyhow::Result<Option<String>> {
    let mut primaries = tracks
        .iter()
        .filter_map(|t| primary_type(t.field("albumtypes")));
    let first = primaries.next();
    if primaries.any(|p| Some(&p) != first.as_ref()) {
        let album = tracks
            .iter()
            .find_map(|t| t.album.clone())
            .unwrap_or_default();
        anyhow::bail!(
            "{album}: its files have different primary release types, so choose one to go with the secondary types"
        );
    }
    Ok(first)
}

/// The release type the form's type controls ask for, as sift writes it, or
/// `None` for no change: a form without them, or one keeping the type as it
/// is. Secondary types chosen with the primary type kept go with the one
/// `tracks` share.
fn typed_release_type(
    form: &[(String, String)],
    tracks: &[sift::meta::Track],
) -> anyhow::Result<Option<String>> {
    let Some(primary) = field(form, "type-primary") else {
        return Ok(None);
    };
    let secondary = form
        .iter()
        .filter(|(k, _)| k == "type-secondary")
        .map(|(_, v)| v.as_str());
    let primary = match primary {
        "keep" if !form.iter().any(|(k, _)| k == "type-secondary") => return Ok(None),
        "keep" => kept_primary(tracks)?.unwrap_or_default(),
        "none" => String::new(),
        p => p.to_string(),
    };
    let typed = std::iter::once(primary.as_str())
        .chain(secondary)
        .collect::<Vec<_>>()
        .join(";");
    Ok(Some(typed_as_written("albumtypes", typed)))
}

/// The secondary types to offer as toggles, each with whether `current`
/// has it: MusicBrainz's, then any other type the files hold beside the
/// primary type (a second primary type, or one MusicBrainz lacks), so it is
/// kept unless taken off.
pub(super) fn type_choices(current: Option<String>) -> Vec<(String, bool)> {
    let current: Vec<String> = typed_as_written("albumtypes", current.unwrap_or_default())
        .split("; ")
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect();
    let has = |t: &str| current.iter().any(|c| c == t);
    let primary = current
        .first()
        .filter(|c| PRIMARY_TYPES.contains(&c.as_str()));
    SECONDARY_TYPES
        .iter()
        .map(|t| (t.to_string(), has(t)))
        .chain(
            current
                .iter()
                .filter(|c| Some(*c) != primary && !SECONDARY_TYPES.contains(&c.as_str()))
                .map(|c| (c.clone(), true)),
        )
        .collect()
}

/// What every file has for `field`, as it would be written, and whether
/// they disagree.
pub(super) fn consensus(tracks: &[sift::meta::Track], field: &str) -> (Option<String>, bool) {
    let mut values = tracks
        .iter()
        .map(|t| t.field(field).map(|v| typed_as_written(field, v)));
    let first = values.next().flatten();
    let varies = values.any(|v| v != first);
    (if varies { None } else { first }, varies)
}

/// The edits the form asks for against the files as they are now: only
/// fields typed differently from what the files have. An album-wide field
/// the files disagree on and left blank is left alone; blanking one they
/// agree on clears it. A number typed as anything but digits is refused,
/// rather than written as no number at all.
pub(in crate::web) fn edits_from(
    tracks: &[sift::meta::Track],
    form: &[(String, String)],
) -> anyhow::Result<TagEdits> {
    let raw = |k: &str| {
        form.iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.trim().to_string())
    };
    let mut edits = TagEdits::default();
    for (field, _) in ALBUM_FIELDS {
        let typed = match *field {
            "albumtypes" => typed_release_type(form, tracks)?,
            _ => raw(&format!("a-{field}")),
        };
        let Some(typed) = typed else {
            continue;
        };
        let (now, varies) = consensus(tracks, field);
        let now = typed_as_written(field, now.unwrap_or_default().trim().to_string());
        // A release type is chosen rather than typed, so none chosen is a choice.
        if (varies && typed.is_empty() && *field != "albumtypes") || (!varies && typed == now) {
            continue;
        }
        edits
            .album
            .push((field.to_string(), (!typed.is_empty()).then_some(typed)));
    }
    for i in 0.. {
        let Some(file) = raw(&format!("t{i}-file")) else {
            break;
        };
        let Some(t) = tracks.iter().find(|t| t.path.to_string_lossy() == file) else {
            continue;
        };
        let mut changes = Vec::new();
        for field in TRACK_FIELDS {
            let Some(typed) = raw(&format!("t{i}-{field}")) else {
                continue;
            };
            if typed != t.field(field).unwrap_or_default().trim() {
                if NUMBERS.contains(field) && !typed.is_empty() && typed.parse::<u32>().is_err() {
                    anyhow::bail!(
                        "{field} for {} must be a number, not {typed:?}",
                        t.path.file_name().unwrap_or_default().to_string_lossy()
                    );
                }
                changes.push((field.to_string(), (!typed.is_empty()).then_some(typed)));
            }
        }
        if !changes.is_empty() {
            edits.tracks.push((t.path.clone(), changes));
        }
    }
    edits.clear_stale_credits(tracks);
    Ok(edits)
}

/// The edits a form for several albums asks of one of them, against its
/// files as they are now. A field typed is set wherever a file has it
/// otherwise; a field left blank is left alone, and one ticked to clear is
/// cleared wherever a file has it.
pub(in crate::web) fn batch_edits_from(
    tracks: &[sift::meta::Track],
    form: &[(String, String)],
) -> anyhow::Result<TagEdits> {
    let mut edits = TagEdits::default();
    let mut asked = false;
    for (field, label) in batch_fields() {
        let clear = crate::web::field(form, &format!("clear-{field}")).is_some();
        let typed = match field {
            // Cleared, the type's other controls are not read.
            "albumtypes" if clear => None,
            "albumtypes" => typed_release_type(form, tracks)?,
            _ => crate::web::field(form, &format!("a-{field}")).map(|v| v.trim().to_string()),
        }
        .unwrap_or_default();
        let typed = typed.as_str();
        let value = match (typed.is_empty(), clear) {
            (true, false) => continue,
            (false, true) => anyhow::bail!("{label}: type a value or tick Clear, not both"),
            (true, true) => None,
            (false, false) => Some(typed.to_string()),
        };
        asked = true;
        if tracks.iter().all(|t| {
            t.field(field)
                .map(|v| typed_as_written(field, v.trim().to_string()))
                == value
        }) {
            continue;
        }
        edits.album.push((field.to_string(), value));
    }
    // An artist renamed wherever a file's whole artist or album artist is
    // that name, in any case; a collaboration naming it is left alone. The
    // name is replaced in the file's list of credits too, so its MusicBrainz
    // ids stay with it.
    let from = field(form, "rename-from").map_or("", str::trim);
    let to = field(form, "rename-to").map_or("", str::trim);
    if from.is_empty() != to.is_empty() {
        anyhow::bail!("Rename an artist: type the name as the files have it and the new name.");
    }
    if !from.is_empty() {
        if field(form, "a-albumartist").is_some_and(|v| !v.trim().is_empty())
            || field(form, "clear-albumartist").is_some()
        {
            anyhow::bail!("Set the album artist or rename an artist, not both.");
        }
        asked = true;
        let named = |v: &str| v.trim().to_lowercase() == from.to_lowercase();
        for t in tracks {
            let mut changes = Vec::new();
            for (field, list, credits) in [
                ("artist", "artists", &t.artists),
                ("albumartist", "albumartists", &t.album_artists),
            ] {
                // A file already as asked is left alone.
                if !t.field(field).is_some_and(|v| named(&v) && v.trim() != to) {
                    continue;
                }
                changes.push((field.to_string(), Some(to.to_string())));
                if credits.iter().any(|c| named(c)) {
                    let renamed: Vec<&str> = credits
                        .iter()
                        .map(|c| if named(c) { to } else { c.as_str() })
                        .collect();
                    changes.push((list.to_string(), Some(renamed.join("; "))));
                }
            }
            if !changes.is_empty() {
                edits.tracks.push((t.path.clone(), changes));
            }
        }
    }
    if !asked {
        anyhow::bail!("Type a value or tick Clear for at least one field.");
    }
    edits.clear_stale_credits(tracks);
    Ok(edits)
}
