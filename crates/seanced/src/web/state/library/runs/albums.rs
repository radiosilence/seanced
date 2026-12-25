//! What a run does to each album.

use std::collections::HashMap;
use std::sync::Arc;

use super::super::action::{Action, ArtChoice};
use super::super::art::{ArtStash, stashed};
use super::super::{key, rel};
use super::{Outcome, Queue, counted};
use crate::library::{AlbumEdit, TagEdits, by_path};
use crate::live::{Topic, Watched};

/// Run an action, saving each album as it finishes, in order, and every
/// one saved before the run is over.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run(
    app: &crate::App,
    state: &Watched<Queue>,
    art: &ArtStash,
    ticket: u64,
    action: Action,
    paths: &[String],
    with: &HashMap<String, String>,
    split: &str,
) -> anyhow::Result<()> {
    let (saves, mut saving) = tokio::sync::mpsc::unbounded_channel::<(String, Option<String>)>();
    let db = app.db.clone();
    let writer = tokio::spawn(async move {
        while let Some((path, to)) = saving.recv().await {
            if let Err(e) = crate::db::library_action_did(&db, ticket, &path, to.as_deref()).await {
                tracing::warn!(error = %e, "could not save the library queue");
            }
        }
    });
    let ran = run_albums(app, state, art, &saves, action, paths, with, split).await;
    drop(saves);
    let _ = writer.await;
    ran
}

#[allow(clippy::too_many_arguments)]
async fn run_albums(
    app: &crate::App,
    state: &Watched<Queue>,
    art: &ArtStash,
    saves: &tokio::sync::mpsc::UnboundedSender<(String, Option<String>)>,
    action: Action,
    paths: &[String],
    with: &HashMap<String, String>,
    split: &str,
) -> anyhow::Result<()> {
    let library = &app.library;
    let root = library.root_text();
    let record = |o: Outcome| {
        let _ = saves.send((o.path.clone(), o.to.clone()));
        state.write(|queue| {
            queue.run.results.push(Arc::new(o));
            queue.run.done += 1;
            [Topic::Run]
        });
    };
    let begin = |album: String| {
        state.write(|queue| {
            queue.run.current = Some(album);
            [Topic::Run]
        });
    };
    if action == Action::Refile {
        // One pass under the index's writer, each album planned again as it
        // moves.
        let dirs: Vec<&str> = paths.iter().map(String::as_str).collect();
        return library
            .refile_each(&by_path(dirs.iter().copied()), &dirs, |m| {
                record(Outcome {
                    ok: m.to.is_some() || m.refused.is_none(),
                    detail: match (&m.to, &m.refused) {
                        (Some(to), _) => format!("→ {}", rel(&root, to)),
                        (None, Some(why)) => why.replace(&format!("{root}/"), ""),
                        (None, None) => "Already where the rules file it.".into(),
                    },
                    to: m.to.clone().filter(|to| *to != m.from),
                    path: m.from,
                    problems: Vec::new(),
                });
            })
            .await;
    }
    if action == Action::Edit {
        // One call, so every album is checked before any is written and a
        // failed write puts back what was already written.
        let edits = paths
            .iter()
            .map(|path| {
                let edits: TagEdits = with
                    .get(&key(path))
                    .and_then(|e| serde_json::from_str(e).ok())
                    .ok_or_else(|| anyhow::anyhow!("no edits given for {path}"))?;
                Ok(AlbumEdit {
                    dir: path.clone(),
                    edits,
                    read: None,
                })
            })
            .collect::<anyhow::Result<Vec<_>>>();
        begin(match paths {
            [one] => one.clone(),
            _ => "all of them together".into(),
        });
        let edited_all = match edits {
            Ok(edits) => library.edit_many(&edits).await,
            Err(e) => Err(e),
        };
        match edited_all {
            Ok(moves) => {
                for m in moves {
                    record(match (m.to, m.refused) {
                        (Some(to), _) if to != m.from => Outcome {
                            detail: format!("→ {}", rel(&root, &to)),
                            to: Some(to),
                            ..edited(m.from)
                        },
                        (_, Some(why)) => Outcome {
                            detail: "tags written; left where it is".into(),
                            problems: vec![why.replace(&format!("{root}/"), "")],
                            ..edited(m.from)
                        },
                        _ => edited(m.from),
                    });
                }
            }
            Err(e) => {
                for path in paths {
                    record(Outcome {
                        path: path.clone(),
                        to: None,
                        ok: false,
                        detail: format!("{e:#}"),
                        problems: Vec::new(),
                    });
                }
            }
        }
        return Ok(());
    }
    let known = match action {
        Action::Credit | Action::Enrich => library.known_artists().await?.splitting_on(split),
        _ => Default::default(),
    };
    for path in paths {
        begin(path.clone());
        let attached = with.get(&key(path)).map(String::as_str);
        let query = by_path([path.as_str()]);
        // What happened, problems on the way, and where the album went.
        let outcome: anyhow::Result<(String, Vec<String>, Option<String>)> = async {
            Ok(match action {
                Action::Refile => unreachable!("re-filed above"),
                Action::Credit => match library.credit_with(&query, &known).await?.pop() {
                    Some(c) => (
                        format!("{} files: {}", c.files, c.artists.join(", ")),
                        c.problems,
                        c.to,
                    ),
                    None => ("nothing to credit".into(), Vec::new(), None),
                },
                Action::Enrich => match library.enrich_with(&query, &known).await?.pop() {
                    Some(e) => {
                        let mut parts = vec![
                            e.gain_db
                                .map_or_else(|| "no gain".to_string(), |g| format!("{g:+.1} dB")),
                        ];
                        if !e.genres.is_empty() {
                            parts.push(e.genres.join(", "));
                        }
                        parts.push(format!("lyrics for {}", e.lyrics));
                        if !e.artists.is_empty() {
                            parts.push(format!("credited {}", e.artists.join(", ")));
                        }
                        (parts.join(" · "), e.problems, e.to)
                    }
                    None => anyhow::bail!("no longer in the library"),
                },
                Action::Reimport => {
                    let Some(release) = attached else {
                        anyhow::bail!("no release chosen");
                    };
                    let r = library.reimport(path, Some(release)).await?;
                    let release = r
                        .release
                        .map(|m| format!("{} — {}", m.artist, m.title))
                        .unwrap_or_default();
                    match (r.to, r.review) {
                        (Some(to), _) if to == *path => {
                            (format!("{release}, retagged in place"), r.problems, None)
                        }
                        (Some(to), _) => (
                            format!("{release} → {}", rel(&root, &to)),
                            r.problems,
                            Some(to),
                        ),
                        (None, Some(why)) => anyhow::bail!("left for review: {why}"),
                        (None, None) => (release, r.problems, None),
                    }
                }
                Action::Edit => unreachable!("edited above"),
                Action::RemoveArt => {
                    let r = library
                        .remove_art(std::slice::from_ref(path), true)
                        .await?
                        .pop()
                        .ok_or_else(|| anyhow::anyhow!("no longer in the library"))?;
                    (
                        format!("removed from {} files", r.files.len()),
                        r.problems,
                        r.to,
                    )
                }
                Action::Convert => {
                    let c = library.convert(path, true, false).await?;
                    if let Some(e) = c.error {
                        anyhow::bail!("{e}");
                    }
                    let did = match c.files.len() {
                        0 => "nothing to convert".to_string(),
                        1 => "1 file converted".to_string(),
                        n => format!("{n} files converted"),
                    };
                    (did, c.problems, c.to)
                }
                Action::SetArt => {
                    let choice: ArtChoice = attached
                        .and_then(|c| serde_json::from_str(c).ok())
                        .ok_or_else(|| anyhow::anyhow!("no image chosen"))?;
                    let image = stashed(art, &choice.token).ok_or_else(|| {
                        anyhow::anyhow!("that image is no longer held; choose it again")
                    })?;
                    let set = library.set_art(path, &image, choice.target(), true).await?;
                    let mut parts = Vec::new();
                    if !set.embedded.is_empty() {
                        parts.push(format!("embedded in {} files", set.embedded.len()));
                    }
                    if let Some(f) = &set.cover_file {
                        parts.push(format!("written as {f}"));
                    }
                    if !set.binned.is_empty() {
                        parts.push(format!("binned {}", set.binned.join(", ")));
                    }
                    (parts.join(" · "), set.problems, set.to)
                }
                Action::Doubles => {
                    let files: Vec<String> = attached
                        .and_then(|a| serde_json::from_str(a).ok())
                        .ok_or_else(|| anyhow::anyhow!("no files chosen"))?;
                    let (to, problems) = library.bin_doubles(path, &files).await?;
                    let n = files.len();
                    let did = format!("{} binned", counted(n, "file"));
                    (did, problems, to)
                }
                Action::Bin => {
                    let Some(keep) = attached else {
                        let to = library.bin_album(path).await?;
                        return Ok((format!("→ {}", to.display()), Vec::new(), None));
                    };
                    let sets = library
                        .duplicates(&by_path([keep, path.as_str()]), true)
                        .await?;
                    match sets
                        .iter()
                        .flat_map(|d| &d.spares)
                        .find(|sp| sp.album.path == *path)
                        .and_then(|sp| sp.binned_to.clone())
                    {
                        Some(to) => (format!("→ {to}"), Vec::new(), None),
                        None => anyhow::bail!("no longer a spare copy; left where it is"),
                    }
                }
            })
        }
        .await;
        record(match outcome {
            Ok((detail, problems, to)) => Outcome {
                path: path.clone(),
                detail: match &to {
                    Some(to) if action != Action::Reimport => {
                        format!("{detail} → {}", rel(&root, to))
                    }
                    _ => detail,
                },
                to,
                ok: true,
                problems: problems
                    .into_iter()
                    .map(|p| p.replace(&format!("{root}/"), ""))
                    .collect(),
            },
            Err(e) => Outcome {
                path: path.clone(),
                to: None,
                ok: false,
                detail: format!("{e:#}"),
                problems: Vec::new(),
            },
        });
    }
    Ok(())
}

/// An album whose tags were written where it is.
fn edited(path: String) -> Outcome {
    Outcome {
        path,
        to: None,
        ok: true,
        detail: "tags written in place".into(),
        problems: Vec::new(),
    }
}
