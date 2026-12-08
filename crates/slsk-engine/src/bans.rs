//! Who gets nothing from us: users banned by name, and patterns a name is
//! matched against, for bots whose names follow a scheme.

use std::collections::HashSet;

use regex::{RegexSet, RegexSetBuilder};

/// Names compare case-insensitively, and patterns match case-insensitively
/// anywhere in a name unless anchored.
#[derive(Debug)]
pub struct Bans {
    names: HashSet<String>,
    patterns: RegexSet,
}

impl Default for Bans {
    fn default() -> Self {
        Self {
            names: HashSet::new(),
            patterns: RegexSet::empty(),
        }
    }
}

impl Bans {
    pub fn new(
        names: impl IntoIterator<Item = String>,
        patterns: &[String],
    ) -> Result<Self, regex::Error> {
        Ok(Self {
            names: names.into_iter().map(|u| u.to_lowercase()).collect(),
            patterns: RegexSetBuilder::new(patterns)
                .case_insensitive(true)
                .build()?,
        })
    }

    pub fn names(names: impl IntoIterator<Item = String>) -> Self {
        Self {
            names: names.into_iter().map(|u| u.to_lowercase()).collect(),
            patterns: RegexSet::empty(),
        }
    }

    /// Whether `pattern` is fit to ban by, and if not, why. A pattern that
    /// matches the empty string matches every name, and is refused.
    pub fn check_pattern(pattern: &str) -> Result<(), String> {
        let bans = Self::new([], &[pattern.to_string()]).map_err(|e| e.to_string())?;
        if bans.patterns.is_match("") {
            return Err("it matches every name".into());
        }
        Ok(())
    }

    pub fn contains(&self, username: &str) -> bool {
        self.names.contains(&username.to_lowercase()) || self.patterns.is_match(username)
    }
}

#[cfg(test)]
mod tests {
    use super::Bans;

    #[test]
    fn matches_names_and_patterns_ignoring_case() {
        let bans = Bans::new(["Alice".into()], &[r"^bot\d{4}$".into()]).unwrap();
        assert!(bans.contains("alice"));
        assert!(bans.contains("BOT1234"));
        assert!(!bans.contains("bot12345"));
        assert!(!bans.contains("bob"));
    }

    #[test]
    fn refuses_a_malformed_pattern() {
        assert!(Bans::check_pattern("bot[").is_err());
        assert!(Bans::check_pattern("^bot").is_ok());
    }

    #[test]
    fn refuses_a_pattern_matching_every_name() {
        assert!(Bans::check_pattern("^bot\\d+|").is_err());
        assert!(Bans::check_pattern("x?").is_err());
        assert!(Bans::check_pattern(".*").is_err());
    }
}
