//! The form that tags are typed into for all the albums ticked. It is posted for, since the paths of the albums may be
//! too long for an address.

use askamastar::{post, view};
use axum::body::Bytes;
use axum::extract::State;
use koan_kit_web as kit;

use super::super::_reads::{Dismiss, Drawer};
use super::super::_typed::{PRIMARY_TYPES, batch_fields, type_choices};
use super::preview::Preview;
use crate::web::state::library::action::Action;
use crate::web::state::library::shelf::{Row, selection};
use crate::web::{Refused, UiState, fields};

#[view("library/batch.html")]
pub(in crate::web) struct BatchView {
    rows: Vec<Row>,
}

impl BatchView {
    fn dismiss(&self) -> String {
        Dismiss::at("lib", Drawer::Preview).to_string()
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
) -> Result<BatchView, Refused> {
    let rows = selection(&s, &fields(&body)).await?;
    Ok(BatchView { rows })
}
