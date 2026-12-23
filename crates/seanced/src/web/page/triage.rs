//! The Triage tab: why albums did not land cleanly, by cause, with every
//! example, over a period chosen in the address.

use askamastar::{Changes, Page, get, view};
use axum::extract::State;
use axum::response::Result;
use koan_kit_web as kit;

use super::Tab;
use crate::jobs::views::TriageCause;
use crate::live::{self, Topic};
use crate::web::UiState;
use crate::web::layout::Frame;

/// The newest events drawn for each cause; the count covers the rest.
const EXAMPLES: usize = 20;

#[get("/triage")]
pub(in crate::web) struct Triage {
    #[default(7)]
    days: i64,
}

#[view("triage/page.html")]
pub(in crate::web) struct TriageView {
    frame: Frame,
    at: Triage,
    causes: Vec<TriageCause>,
    error: Option<String>,
}

impl TriageView {
    fn periods(&self) -> &'static [i64] {
        &[7, 30, 90]
    }
    fn label(&self, cause: &str) -> &'static str {
        cause_label(cause)
    }
    fn ago(&self, at: &chrono::DateTime<chrono::Utc>) -> kit::Time<'static> {
        crate::web::ago(*at)
    }
}

impl Page for Triage {
    type Cx = State<UiState>;
    type View = TriageView;

    async fn load(&self, s: &State<UiState>) -> Result<TriageView> {
        let (causes, error) = match crate::jobs::views::triage(&s.app, self.days, EXAMPLES).await {
            Ok(causes) => (causes, None),
            Err(e) => (Vec::new(), Some(e.to_string())),
        };
        Ok(TriageView {
            frame: Frame::of(&s.app, Tab::Triage).await?,
            at: self.clone(),
            causes,
            error,
        })
    }

    fn changes(&self, _: &State<UiState>) -> Option<Changes> {
        Some(live::follow([Topic::Outcomes]))
    }
}

/// Why an outcome happened, from the fixed set of causes, as a person would say it.
pub(in crate::web) fn cause_label(cause: &str) -> &'static str {
    match cause {
        "peer_failed" => "The peer failed every file",
        "stalled_peer" => "The peer stalled",
        "corrupt_copy" => "Files that are not valid audio",
        "no_audio" => "No audio in the folder",
        "requested" => "Another copy was asked for",
        "untagged" => "Tags too poor to import as-is",
        "no_candidates" => "MusicBrainz had nothing",
        "incomplete" => "Tracks missing against the release",
        "extra_files" => "Files the release does not have",
        "weak_match" => "Match too weak to apply unasked",
        "lossy_source" => "Lossy audio",
        "upsampled" => "Upsampled audio",
        "mb_unavailable" => "MusicBrainz unavailable",
        "discogs_unavailable" => "Discogs unavailable",
        "import_error" => "Import error",
        _ => "Other",
    }
}
