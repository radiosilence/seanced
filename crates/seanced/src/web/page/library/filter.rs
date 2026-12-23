//! What the list is narrowed to, as the address and every form over it carry it.

use axum::response::Result;

/// What the list shows: a search, an import date, and which albums.
#[derive(Clone, Default, Debug, PartialEq, serde::Deserialize, Eq, Hash)]
#[serde(default)]
pub(in crate::web) struct Filter {
    #[serde(deserialize_with = "trimmed")]
    pub(in crate::web) q: String,
    /// `today`, `week`, `month`, or `date` with `from` (`YYYY-MM-DD`).
    #[serde(deserialize_with = "trimmed")]
    pub(in crate::web) since: String,
    #[serde(deserialize_with = "trimmed")]
    pub(in crate::web) from: String,
    /// Empty for every album, `dups`, `formats`, `moves`, `converted` or
    /// `untagged`.
    #[serde(deserialize_with = "trimmed")]
    pub(in crate::web) show: String,
    /// Empty for every format, else one of [`FORMATS`].
    #[serde(deserialize_with = "trimmed")]
    pub(in crate::web) format: String,
}

/// The formats the list can be narrowed to, as sift names them: an album's
/// format is its first track's.
pub(in crate::web) const FORMATS: &[&str] = &[
    "FLAC", "WAV", "AIFF", "ALAC", "WavPack", "APE", "MP3", "AAC", "OGG", "Opus",
];

fn trimmed<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = <String as serde::Deserialize>::deserialize(d)?;
    Ok(s.trim().to_string())
}

impl Filter {
    /// The filter a posted form carries alongside its other fields.
    pub(in crate::web) fn from_fields(f: &[(String, String)]) -> Self {
        use serde::Deserialize as _;
        use serde::de::value::{Error, MapDeserializer};
        let pairs = f.iter().map(|(k, v)| (k.as_str(), v.as_str()));
        Self::deserialize(MapDeserializer::<_, Error>::new(pairs)).unwrap_or_default()
    }

    /// The earliest import time the filter admits, in seconds. Days,
    /// weeks (from Monday) and months start at midnight where `now` is.
    pub(in crate::web) fn since_secs<Tz: chrono::TimeZone>(
        &self,
        now: chrono::DateTime<Tz>,
    ) -> Option<i64> {
        let tz = now.timezone();
        let day = |d: chrono::NaiveDate| {
            tz.from_local_datetime(&d.and_hms_opt(0, 0, 0)?)
                .earliest()
                .map(|t| t.timestamp())
        };
        match self.since.as_str() {
            "today" => day(now.date_naive()),
            "week" => {
                use chrono::Datelike;
                let today = now.date_naive();
                day(today - chrono::Duration::days(today.weekday().num_days_from_monday().into()))
            }
            "month" => {
                use chrono::Datelike;
                day(now.date_naive().with_day(1)?)
            }
            "date" => chrono::NaiveDate::parse_from_str(&self.from, "%Y-%m-%d")
                .ok()
                .and_then(day),
            _ => None,
        }
    }

    /// The query: the search's terms, the import date, then newest first.
    /// A sort in the search comes before the default one.
    pub(in crate::web) fn terms(&self) -> Vec<String> {
        let mut terms: Vec<String> = self.q.split_whitespace().map(String::from).collect();
        if let Some(t) = self.since_secs(chrono::Local::now()) {
            terms.push(format!("added:{t}.."));
        }
        if let Some(f) = FORMATS.iter().find(|f| **f == self.format) {
            terms.push(format!("format:={f}"));
        }
        terms.extend(["added-", "albumartist+", "album+"].map(String::from));
        terms
    }
}
