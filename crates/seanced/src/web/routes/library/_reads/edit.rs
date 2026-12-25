//! The form that an album's tags are typed into.

use askamastar::{get, view};
use axum::extract::State;
use koan_kit_web as kit;

use super::super::_actions::preview::Preview;
use super::super::_typed::{ALBUM_FIELDS, PRIMARY_TYPES, consensus, primary_type, type_choices};
use super::super::slot_of;
use super::{Dismiss, Drawer};
use crate::web::UiState;
use crate::web::state::library::action::Action;

#[view("library/edit.html")]
pub(in crate::web) struct EditView {
    path: String,
    slot: String,
    tracks: Vec<sift::meta::Track>,
}

impl EditView {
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
        Dismiss::at(&self.slot, Drawer::Edit).to_string()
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
) -> Result<EditView, EditTrouble> {
    let slot = slot_of(&path);
    match s.app.library.tracks(&path).await {
        Ok(tracks) => Ok(EditView { slot, path, tracks }),
        Err(e) => Err(EditTrouble {
            slot,
            error: format!("{e:#}"),
        }),
    }
}

/// Why an album's tags could not be read, where the form would be.
#[view("library/edit_trouble.html")]
pub(in crate::web) struct EditTrouble {
    slot: String,
    error: String,
}
