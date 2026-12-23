//! Downloading what a peer shares: files ticked, one file, or a folder and all under it, asking first when that is a lot.

use std::collections::BTreeMap;

use anyhow::Context as _;
use askama::Template;
use askamastar::{Action, Back, post, said};
use axum::extract::State;
use axum::response::{IntoResponse as _, Response, Result};
use koan_kit_web as kit;
use slsk_engine::slsk_proto::RawStr;
use slsk_engine::slsk_proto::peer::Directory;

use super::place::{Key, parent, under, within};
use crate::web::{Draw, Refused, UiState};

/// Files of one folder on a peer, downloaded as an album of their own.
#[post("/browse/{username}/files")]
pub(in crate::web) struct DownloadFiles {
    username: String,
    f: Vec<Key>,
    /// What was agreed to, when it is more than goes without asking.
    confirmed: Option<String>,
}

pub(in crate::web) async fn download_files(
    State(s): State<UiState>,
    back: Back,
    DownloadFiles {
        username,
        f,
        confirmed,
    }: DownloadFiles,
) -> Result<Response, Refused> {
    download_album(&s, back, &username, f, confirmed).await
}

/// One file on a peer, from its own row.
#[post("/browse/{username}/file/{key}")]
pub(in crate::web) struct DownloadFile {
    username: String,
    key: Key,
}

pub(in crate::web) async fn download_file(
    State(s): State<UiState>,
    back: Back,
    DownloadFile { username, key }: DownloadFile,
) -> Result<Response, Refused> {
    download_album(&s, back, &username, vec![key], None).await
}

/// What is said when a peer's listing has lapsed since the page showed it.
const EXPIRED: &str = "That listing has expired; browse the folder again.";

/// `wanted`, all in one folder. Sizes come from the listing the page was drawn
/// from, not from the form.
async fn download_album(
    s: &UiState,
    back: Back,
    username: &str,
    wanted: Vec<Key>,
    confirmed: Option<String>,
) -> Result<Response, Refused> {
    let Some(at) = wanted.first().map(|f| parent(&f.0).to_vec()) else {
        return Err(Refused::because("Tick the files to download."));
    };
    let Some(Ok((listing, _))) = s.peers.shares.answer(username) else {
        return Err(Refused::because(EXPIRED));
    };
    let Some(dir) = listing.iter().find(|d| d.name.as_bytes() == at.as_slice()) else {
        return Err(Refused::because("That folder is no longer in the listing."));
    };
    let files: Vec<(RawStr, u64)> = dir
        .files
        .iter()
        .filter_map(|f| {
            let mut full = at.clone();
            full.push(b'\\');
            full.extend_from_slice(f.name.as_bytes());
            let full = Key(full);
            wanted
                .contains(&full)
                .then(|| (RawStr(full.0.into()), f.size))
        })
        .collect();
    if files.is_empty() {
        return Err(Refused::because(
            "Those files are no longer in the listing.",
        ));
    }
    let fields = wanted.iter().map(|f| (DownloadFiles::F, f.to_string()));
    let action = DownloadFiles::at(username);
    let sizes = files.iter().map(|f| f.1);
    if let Some(asked) = confirm_download(&action, fields.collect(), confirmed, sizes) {
        return Ok(asked);
    }
    let title = dir
        .name
        .to_string_lossy()
        .rsplit('\\')
        .next()
        .unwrap_or_default()
        .to_string();
    let job = s.app.jobs.from_files(username, files, title).await?;
    Ok((said(format!("Downloading {}", job.title)), back).into_response())
}

#[derive(Template)]
#[template(path = "downloads/confirm.html")]
struct DownloadConfirm<'a> {
    action: &'a Action,
    fields: Vec<(&'static str, String)>,
    count: usize,
    size: String,
    confirmation: String,
}

/// Ask about the files the handler will queue, including artwork and nested
/// albums, before doing `action` with `fields`. What is agreed to is the
/// total: a listing asked for again can change it between the two requests.
pub(in crate::web) fn confirm_download(
    action: &Action,
    fields: Vec<(&'static str, String)>,
    confirmed: Option<String>,
    sizes: impl Iterator<Item = u64>,
) -> Option<Response> {
    let (count, bytes) = sizes.fold((0usize, 0u128), |(n, sum), size| {
        (n + 1, sum + u128::from(size))
    });
    if count <= 50 {
        return None;
    }
    let confirmation = format!("{count}-{bytes}");
    if confirmed.as_ref() == Some(&confirmation) {
        return None;
    }
    let size = if bytes < 10_000_000 {
        "<0.01".to_owned()
    } else {
        format!("{:.2}", bytes as f64 / 1e9)
    };
    let sheet = DownloadConfirm {
        action,
        fields,
        count,
        size,
        confirmation,
    }
    .draw();
    Some(askama_datastar::events([crate::web::insert(
        "#download-confirm",
        askama_datastar::ElementPatchMode::Replace,
        &sheet,
    )]))
}

/// Every folder at or under `at` that holds music, grouped into albums: a
/// disc folder ("CD1") belongs to its parent, and its name becomes the
/// file's subdirectory so same-named tracks on different discs stay apart.
/// A folder with no music (scans, artwork, extras) goes with the nearest
/// album above it, as a subdirectory, and is left out when there is none:
/// alone it is no album, and searching for its name finds someone else's.
pub(in crate::web) fn albums(
    dirs: &[Directory],
    at: &[u8],
) -> BTreeMap<Vec<u8>, Vec<(RawStr, u64, String)>> {
    let mut out: BTreeMap<Vec<u8>, Vec<(RawStr, u64, String)>> = BTreeMap::new();
    let mut extras = Vec::new();
    for d in dirs {
        let name = d.name.as_bytes();
        if d.files.is_empty() || !within(name, at) {
            continue;
        }
        let music = d
            .files
            .iter()
            .any(|f| crate::folders::is_audio_name(&f.name.to_string_lossy()));
        if !music {
            extras.push(d);
            continue;
        }
        let (root, sub) = match name.iter().rposition(|b| *b == b'\\') {
            Some(i)
                if i >= at.len()
                    && crate::folders::is_disc(&String::from_utf8_lossy(&name[i + 1..])) =>
            {
                (
                    name[..i].to_vec(),
                    String::from_utf8_lossy(&name[i + 1..]).into_owned(),
                )
            }
            _ => (name.to_vec(), String::new()),
        };
        let files = out.entry(root).or_default();
        for f in &d.files {
            let mut full = name.to_vec();
            full.push(b'\\');
            full.extend_from_slice(f.name.as_bytes());
            files.push((RawStr(full.into()), f.size, sub.clone()));
        }
    }
    for d in extras {
        let name = d.name.as_bytes();
        let Some(root) = out
            .keys()
            .filter(|r| under(name, r))
            .max_by_key(|r| r.len())
            .cloned()
        else {
            continue;
        };
        let sub = String::from_utf8_lossy(&name[root.len() + 1..]).replace('\\', "/");
        let files = out.get_mut(&root).expect("a key just found");
        for f in &d.files {
            let mut full = name.to_vec();
            full.push(b'\\');
            full.extend_from_slice(f.name.as_bytes());
            files.push((RawStr(full.into()), f.size, sub.clone()));
        }
    }
    out
}

/// More than this is a whole collection, not a folder of albums.
const MAX_ALBUMS: usize = 200;

/// A folder on a peer and everything under it, one job per album.
#[post("/browse/{username}/tree/{key}")]
pub(in crate::web) struct DownloadTree {
    username: String,
    key: Key,
    /// What was agreed to, when it is more than goes without asking.
    confirmed: Option<String>,
}

/// Files and sizes come from the listing the page was drawn from.
pub(in crate::web) async fn download_tree(
    State(s): State<UiState>,
    back: Back,
    DownloadTree {
        username,
        key,
        confirmed,
    }: DownloadTree,
) -> Result<Response, Refused> {
    let Some(Ok((listing, _))) = s.peers.shares.answer(&username) else {
        return Err(Refused::because(EXPIRED));
    };
    let albums = albums(&listing, &key.0);
    if albums.is_empty() {
        return Err(Refused::because("There is no music under that folder."));
    }
    if albums.len() > MAX_ALBUMS {
        return Err(Refused::because(format!(
            "That is {} albums; open a folder with at most {MAX_ALBUMS}.",
            albums.len()
        )));
    }
    let action = DownloadTree::at(&username, &key);
    let sizes = albums.values().flatten().map(|f| f.1);
    if let Some(asked) = confirm_download(&action, Vec::new(), confirmed, sizes) {
        return Ok(asked);
    }
    let count = albums.len();
    let mut started = Vec::new();
    for (root, files) in albums {
        let folder = RawStr(root.into()).to_string_lossy();
        let title = folder.rsplit('\\').next().unwrap_or_default().to_string();
        let jobs = &s.app.jobs;
        let job = jobs.from_listing(&username, Some(folder), files, title);
        let job = job
            .await
            .with_context(|| format!("started {} of {count} albums", started.len()))?;
        started.push(job.title);
    }
    let words = match started.as_slice() {
        [one_title] => format!("Downloading {one_title}"),
        _ => format!("Downloading {count} albums"),
    };
    Ok((said(words), back).into_response())
}

#[cfg(test)]
mod confirmation_tests {
    use super::*;

    #[test]
    fn large_downloads_require_confirmation_of_the_current_total() {
        let ask = |count, confirmed: Option<&str>| {
            let sizes = std::iter::repeat_n(20_000_000, count);
            let action = DownloadFiles::at("peer");
            confirm_download(&action, Vec::new(), confirmed.map(str::to_string), sizes).is_some()
        };
        assert!(!ask(50, None));
        assert!(ask(51, None));
        assert!(!ask(51, Some("51-1020000000")));
        assert!(ask(52, Some("51-1020000000")));
    }

    #[test]
    fn confirmation_keeps_repeated_fields_and_escapes_the_peer() {
        let sheet = DownloadConfirm {
            action: &DownloadFiles::at("<peer>"),
            fields: vec![("f", "<one>".into()), ("f", "two".into())],
            count: 51,
            size: "1.02".into(),
            confirmation: "51-1020000000".into(),
        }
        .render()
        .unwrap();
        assert!(sheet.contains("1.02 GB"));
        assert!(sheet.contains(&askama_datastar::escaping::escaped("<one>")));
        assert!(!sheet.contains("<peer>"));
        assert_eq!(sheet.matches("name=\"f\"").count(), 2);
    }
}
