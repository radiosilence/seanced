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

use super::super::_album::title_of;
use super::super::_plan::{Ask, Body, PlannedView, plan_one};
use super::super::_reads::{Dismiss, Drawer};
use super::super::_typed::{batch_edits_from, edits_from};
use super::super::slot_or_lib;
use super::apply::Apply;
use crate::web::state::library::action::{Action, ArtChoice};
use crate::web::state::library::art::{stash, stashed};
use crate::web::state::library::shelf::{Row, selection};
use crate::web::{Draw, Refused, UiState, field, fields, insert};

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

async fn previewed(
    s: UiState,
    action: Action,
    form: Vec<(String, String)>,
) -> Result<Response, Refused> {
    let rows = selection(&s, &form).await?;
    let root = s.app.library.root_text();
    let ask = ask(&s, action, &form, &rows).await?;
    let slot = slot_or_lib(field(&form, "slot").unwrap_or_default()).to_string();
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

/// New art for the album open in detail, from an uploaded image or a URL,
/// which come as multipart.
#[post("/library/art/preview")]
pub(in crate::web) struct ArtPreview {}

/// It is read and checked, kept for applying, and previewed as any other
/// action.
pub(in crate::web) async fn art_preview(
    _: ArtPreview,
    State(s): State<UiState>,
    mut multipart: axum::extract::Multipart,
) -> Result<Response, Refused> {
    let mut form = Vec::new();
    let mut upload = Vec::new();
    while let Some(field) = multipart.next_field().await? {
        let name = field.name().unwrap_or_default().to_string();
        if name == "image" {
            upload = field.bytes().await?.to_vec();
        } else {
            form.push((name, field.text().await?));
        }
    }
    let url = field(&form, "url").map(str::trim).unwrap_or_default();
    let image = if !upload.is_empty() {
        s.app.library.prepare_art(&upload)?
    } else if !url.is_empty() {
        s.app.library.fetch_art(url).await?
    } else {
        return Err(Refused::because("choose an image file or give its URL"));
    };
    form.push(("art".into(), stash(&s.art, image)));
    previewed(s, Action::SetArt, form).await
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
        Dismiss::at(self.slot, Drawer::Preview).to_string()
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
