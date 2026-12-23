//! The forms that tags are typed into: an album's, and one for all the albums ticked.

use askama::Template;
use askamastar::{get, post};
use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use koan_kit_web as kit;

use super::super::shelf::{Row, selection};
use super::super::{Dismiss, Part, slot_of};
use super::typed::{
    ALBUM_FIELDS, PRIMARY_TYPES, batch_fields, consensus, primary_type, type_choices,
};
use crate::web::{Draw, Refused, UiState, fields};

#[derive(Template)]
#[template(path = "library/edit.html")]
struct EditView<'a> {
    path: &'a str,
    slot: String,
    tracks: Vec<sift::meta::Track>,
}

impl EditView<'_> {
    fn differs(&self, field: &str) -> &'static str {
        if self.varies(field) {
            "(differs between files)"
        } else {
            ""
        }
    }

    fn fields(&self) -> &'static [(&'static str, &'static str)] {
        ALBUM_FIELDS
    }
    fn now(&self, field: &str) -> String {
        consensus(&self.tracks, field).0.unwrap_or_default()
    }
    fn varies(&self, field: &str) -> bool {
        consensus(&self.tracks, field).1
    }
    fn primary(&self) -> Option<String> {
        primary_type(consensus(&self.tracks, "albumtypes").0)
    }
    fn is_primary(&self, t: &str) -> bool {
        PRIMARY_TYPES.contains(&t)
    }
    fn type_choices(&self) -> Vec<(String, bool)> {
        type_choices(consensus(&self.tracks, "albumtypes").0)
    }
    /// The primary type as the files have it, or `keep` when they differ.
    fn primary_select(&self) -> kit::Select<'static> {
        let varies = self.varies("albumtypes");
        let select = kit::Select::new("type-primary")
            .label("Primary release type")
            .id(format!("{}-type", self.slot))
            .datastar(
                "on:change",
                "el.closest('.field').querySelectorAll('[data-primary] input').forEach(c => c.checked = false)",
            );
        let select = if varies {
            select.option("keep", "(differs between files)")
        } else {
            select
        };
        let chosen = if varies {
            "keep".to_string()
        } else {
            self.primary().unwrap_or_else(|| "none".to_string())
        };
        select
            .option("none", "none")
            .options(PRIMARY_TYPES.iter().map(|p| (*p, *p)))
            .selected(chosen)
    }
    fn value(&self, t: &sift::meta::Track, field: &str) -> String {
        t.field(field).unwrap_or_default()
    }
    fn file(&self, t: &sift::meta::Track) -> String {
        t.path.to_string_lossy().into_owned()
    }
    fn dismiss(&self) -> String {
        Dismiss::at(&self.slot, Part::Edit).to_string()
    }
}

/// The album's tags as a form: album-wide fields, then each file's own.
#[get("/library/album/edit")]
pub(in crate::web) struct EditForm {
    path: String,
}

pub(in crate::web) async fn edit_form(
    State(s): State<UiState>,
    EditForm { path }: EditForm,
) -> Response {
    let slot = slot_of(&path);
    crate::web::one(match s.app.library.tracks(&path).await {
        Ok(tracks) => {
            let path = &path;
            EditView { slot, path, tracks }.draw()
        }
        Err(e) => Unread {
            slot,
            error: format!("{e:#}"),
        }
        .draw(),
    })
}

/// Why an album's tags could not be read, where the form would be.
#[derive(Template)]
#[template(path = "library/unread.html")]
struct Unread {
    slot: String,
    error: String,
}

#[derive(Template)]
#[template(path = "library/batch.html")]
struct BatchView<'a> {
    rows: &'a [Row],
}

impl BatchView<'_> {
    fn dismiss(&self) -> String {
        Dismiss::at("lib", Part::Preview).to_string()
    }
    fn fields(&self) -> Vec<(&'static str, &'static str)> {
        batch_fields().collect()
    }
    fn is_primary(&self, t: &str) -> bool {
        PRIMARY_TYPES.contains(&t)
    }
    fn type_choices(&self) -> Vec<(String, bool)> {
        type_choices(None)
    }
    fn primary_select(&self) -> kit::Select<'static> {
        kit::Select::new("type-primary")
            .label("Primary release type")
            .option("keep", "leave as is")
            .options(PRIMARY_TYPES.iter().map(|p| (*p, *p)))
            .selected("keep")
    }
}

/// Album-wide fields for the albums ticked in the list, set on all of them.
#[post("/library/edit")]
pub(in crate::web) struct BatchForm {}

pub(in crate::web) async fn batch_form(
    _: BatchForm,
    State(s): State<UiState>,
    body: Bytes,
) -> Result<Response, Refused> {
    let rows = selection(&s, &fields(&body)).await?;
    if rows.is_empty() {
        return Err(Refused::because("nothing selected"));
    }
    Ok(crate::web::one(BatchView { rows: &rows }.draw()))
}
