//! What a job's card says to do about it.

use super::super::_actions::Step;
use super::Card;

/// A suggested next step for a job, with the reason in a person's terms.
pub(super) struct Advice {
    pub(super) choice: Choice,
    pub(super) label: &'static str,
    pub(super) why: String,
}

/// What a suggestion does.
#[derive(PartialEq)]
pub(super) enum Choice {
    Step(Step),
    Release(String),
}

impl Card {
    /// The one action most likely right, and why: the judgement a person
    /// would otherwise make from the evidence on the card.
    pub(super) fn advice(&self) -> Option<Advice> {
        let j = &self.j;
        let next = |why: String| Advice {
            choice: Choice::Step(Step::Next),
            label: "Try another copy",
            why,
        };
        match j.status.as_str() {
            "review" => {
                let best = j.candidates.first();
                if let Some(c) = best
                    && c.missing == 0
                    && c.extra == 0
                    && c.distance <= 0.12
                {
                    return Some(Advice {
                        choice: Choice::Release(c.release_id.to_string()),
                        label: "Use this release",
                        why: format!(
                            "{} — {} lines up track for track; only details such as the credit differ.",
                            c.artist, c.title
                        ),
                    });
                }
                // Only once checked and found clean: an unchecked job may be
                // refused, and a suggestion has to be one that works.
                if best.is_none() && j.as_is_blocker.as_deref() == Some("") {
                    return Some(Advice {
                        choice: Choice::Step(Step::AsIs),
                        label: "Import as-is",
                        why: "MusicBrainz doesn't have this release, and the files are properly tagged.".into(),
                    });
                }
                if j.alternates > 0 {
                    return Some(next(match best {
                        None => "MusicBrainz doesn't have it and these files aren't tagged well enough to file; another copy may be.".into(),
                        Some(c) if c.missing > 0 => format!("This copy is missing {} tracks.", c.missing),
                        Some(_) => "No release fits these files closely.".into(),
                    }));
                }
                best.map(|c| Advice {
                    choice: Choice::Release(c.release_id.to_string()),
                    label: "Use the closest release",
                    why: "No other copy to try.".into(),
                })
            }
            "suspect" => {
                let flagged: Vec<_> = j
                    .analysis
                    .iter()
                    .filter(|t| {
                        !matches!(
                            t.verdict,
                            crate::analysis::Verdict::Lossless
                                | crate::analysis::Verdict::Uncertain
                        )
                    })
                    .collect();
                let padded = !flagged.is_empty()
                    && flagged.iter().all(|t| {
                        t.estimate
                            .as_deref()
                            .is_some_and(|e| e.contains("16-bit content"))
                    });
                if padded {
                    return Some(Advice {
                        choice: Choice::Step(Step::Approve),
                        label: "Import anyway",
                        why:
                            "Only padded: CD-quality audio in a 24-bit container. Nothing is lost."
                                .into(),
                    });
                }
                if j.alternates > 0 {
                    return Some(next(
                        "The audio may not be true lossless; another copy may be clean.".into(),
                    ));
                }
                Some(Advice {
                    choice: Choice::Step(Step::Approve),
                    label: "Import anyway",
                    why: "No other copy; the audio may not be true lossless.".into(),
                })
            }
            "failed" if j.alternates > 0 => Some(next("This copy couldn't be fetched.".into())),
            "failed" => Some(Advice {
                choice: Choice::Step(Step::Retry),
                label: "Retry",
                why: "No other copy was found.".into(),
            }),
            _ => None,
        }
    }

    /// Whether to show `step` among the other choices: it applies, and is not
    /// already the suggestion.
    pub(super) fn offer(&self, step: Step) -> bool {
        let j = &self.j;
        let applies = match step {
            Step::Approve => j.status == "suspect",
            Step::Next => {
                matches!(j.status.as_str(), "review" | "suspect" | "failed") && j.alternates > 0
            }
            Step::AsIs => {
                matches!(j.status.as_str(), "review" | "waiting") && self.as_is_blocked().is_none()
            }
            Step::Retry => matches!(j.status.as_str(), "failed" | "cancelled"),
            Step::Cancel => matches!(j.status.as_str(), "downloading" | "waiting"),
            Step::Finish => j.finishable && j.username.is_some(),
            Step::Remove => j.status != "importing",
            Step::Scam => {
                j.username.is_some() && !matches!(j.status.as_str(), "importing" | "imported")
            }
        };
        applies && self.advice().is_none_or(|a| a.choice != Choice::Step(step))
    }

    /// What the job needs from the person, in their terms; the reason
    /// underneath is the machine's.
    pub(super) fn ask(&self) -> Option<&'static str> {
        let j = &self.j;
        match j.status.as_str() {
            "review" if j.candidates.is_empty() && self.as_is_blocked().is_some() => Some(
                "MusicBrainz has nothing that fits these files, and their tags are not enough to file them as they are. Correct the tags or try another copy.",
            ),
            "review" if j.candidates.is_empty() => Some(
                "MusicBrainz has nothing that fits these files. Import them as they are tagged, or try another copy.",
            ),
            "review" => Some(
                "Not sure which release this is. Pick the one that matches, or try another copy.",
            ),
            "waiting" if !j.candidates.is_empty() => Some(
                "MusicBrainz is down, and Discogs has these but none closely enough to file by itself. Pick one now, or it waits for MusicBrainz a little longer and then asks.",
            ),
            "suspect" => Some(
                "Some tracks may not be true lossless. Check the spectrograms, then import anyway or try another copy.",
            ),
            "failed" => Some("This one could not finish."),
            _ => None,
        }
    }
}
