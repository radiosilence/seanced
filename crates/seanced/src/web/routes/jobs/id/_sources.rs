//! Where a job's files come from, the other copies it can move to, and what has
//! happened to it: on the job's own page, and read into its card on the list.

use askama::Template;
use koan_kit_web as kit;

use crate::web::routes::browse::_place::Key;
use crate::web::routes::browse::Browse;
use crate::web::routes::triage;

/// A job's current source, the other copies it can move to, and its history.
#[derive(Template)]
#[template(path = "jobs/id/sources.html")]
pub(in crate::web) struct Sources {
    current: Option<SourceLine>,
    others: Vec<SourceLine>,
    events: Vec<crate::db::JobEvent>,
}

/// Where a job's files come from, or could.
struct SourceLine {
    /// The peer, or the host of a download link.
    from: String,
    /// The peer's profile; none for a link.
    profile: Option<String>,
    /// The folder, and where it is in the peer's shares.
    folder: Option<(String, String)>,
    /// Files and bytes the search found there; none when not recorded.
    found: Option<(usize, u64)>,
}

impl SourceLine {
    fn peer(username: &str, folder: Option<(&str, &[u8])>, found: Option<(usize, u64)>) -> Self {
        Self {
            from: username.to_string(),
            profile: Some(crate::web::profile_href(username)),
            folder: folder.map(|(f, raw)| {
                (
                    f.to_string(),
                    Browse::at()
                        .username(username)
                        .key(Key(raw.to_vec()))
                        .to_string(),
                )
            }),
            found,
        }
    }
}

impl Sources {
    pub(in crate::web) fn new(
        job: Option<&crate::db::Job>,
        events: Vec<crate::db::JobEvent>,
    ) -> Self {
        use crate::db::Source;
        let current = job.map(|j| match &j.source.0 {
            Source::Soulseek {
                username,
                folder,
                folder_raw,
            } => SourceLine::peer(username, Some((folder, folder_raw)), None),
            Source::Files {
                username, folder, ..
            } => SourceLine::peer(username, folder.as_deref().map(|f| (f, f.as_bytes())), None),
            Source::Url { url } => SourceLine {
                from: crate::jobs::host(url),
                profile: None,
                folder: None,
                found: None,
            },
        });
        let others = job
            .map(|j| {
                j.alternates
                    .0
                    .iter()
                    .map(|a| {
                        let found = (!a.files.is_empty())
                            .then(|| (a.files.len(), a.files.iter().map(|f| f.1).sum()));
                        SourceLine::peer(&a.username, Some((&a.folder, &a.folder_raw)), found)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            current,
            others,
            events,
        }
    }

    pub(in crate::web) fn title(&self) -> String {
        self.events
            .last()
            .map_or_else(String::new, |e| e.title.clone())
    }

    fn outcome(&self, outcome: &str) -> &'static str {
        match outcome {
            "imported" => "imported",
            "review" => "held for a choice of release",
            "suspect" => "held to check quality",
            "failed" => "failed",
            "fallback" => "moved to another copy",
            "deferred" => "put off",
            _ => "other",
        }
    }
    fn cause(&self, cause: &str) -> &'static str {
        triage::cause_label(cause)
    }
    fn ago(&self, at: &chrono::DateTime<chrono::Utc>) -> kit::Time<'static> {
        crate::web::ago(*at)
    }
    fn size(&self, bytes: &u64) -> String {
        kit::size(*bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::Sources;

    #[test]
    fn sources_link_folders_by_their_bytes_and_skip_unrecorded_counts() {
        use crate::db::{Alternate, Job as Row, Source};
        let raw = b"music\\caf\xe9".to_vec();
        let row = Row::new(
            "me".into(),
            "a".into(),
            Source::Soulseek {
                username: "peer".into(),
                folder: String::from_utf8_lossy(&raw).into_owned(),
                folder_raw: raw.clone(),
            },
            vec![
                Alternate {
                    username: "old".into(),
                    folder: "x".into(),
                    folder_raw: b"x".to_vec(),
                    files: Vec::new(),
                },
                Alternate {
                    username: "new".into(),
                    folder: "y".into(),
                    folder_raw: b"y".to_vec(),
                    files: vec![(b"y\\1.flac".to_vec(), 10), (b"y\\2.flac".to_vec(), 5)],
                },
            ],
        );
        let view = Sources::new(Some(&row), Vec::new());
        let current = view.current.as_ref().unwrap();
        assert_eq!(
            current.folder.as_ref().unwrap().1,
            "/browse?username=peer&key=bXVzaWNcY2Fm6Q"
        );
        let found: Vec<_> = view.others.iter().map(|o| o.found).collect();
        assert_eq!(found, [None, Some((2, 15))]);
        let html = askama::Template::render(&view).unwrap();
        let words: Vec<_> = html.split_whitespace().collect();
        assert!(words.join(" ").contains("2 files · 15 B"), "{html}");
    }
}
