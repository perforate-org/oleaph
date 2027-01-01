//! What an app says it was built with and from ([`Makings`]), and which
//! vulnerabilities the Go it was built with has ([`flaws`]).
//!
//! A program in Go carries Go's standard library, so a fix of that reaches the
//! app only once it is built again. Whoever has to see to that learns here
//! what an app was built with, and of which commit, to build the same again.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

pub mod flaws;

/// What an app says it was built with and from. Nobody checks it: whoever
/// builds an app can have it say anything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Makings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    go: Option<GoVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sdk: Option<Word>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<Word>,
}

impl Makings {
    /// Those that `said` tells, the JSON in the custom section `oleaph:built` of
    /// an app, if it tells any.
    #[must_use]
    pub fn read(said: &[u8]) -> Option<Self> {
        serde_json::from_slice(said).ok()
    }

    /// The version of Go whose standard library is in the app.
    #[must_use]
    pub const fn go(&self) -> Option<GoVersion> {
        self.go
    }

    /// The version of Oleaph's SDK, such as `v0.3.1`.
    #[must_use]
    pub fn sdk(&self) -> Option<&str> {
        self.sdk.as_ref().map(Word::as_str)
    }

    /// The commit whose files it is built from. The version of the SDK alone
    /// may be another than the commit names.
    #[must_use]
    pub fn commit(&self) -> Option<&str> {
        self.commit.as_ref().map(Word::as_str)
    }
}

/// The name of a version or a commit: scripts are told it in a line, so it is of
/// letters, digits and `.`, `-`, `+` and `_`, and does not look like an option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
struct Word(String);

impl Word {
    /// The most letters it has.
    const MOST: usize = 128;

    fn as_str(&self) -> &str {
        &self.0
    }
}

/// The text is no name of a version or a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not the name of a version or a commit")]
struct Wordless;

impl TryFrom<String> for Word {
    type Error = Wordless;

    fn try_from(text: String) -> Result<Self, Wordless> {
        let allowed = |letter: char| letter.is_ascii_alphanumeric() || ".-+_".contains(letter);
        let begins = text.starts_with(|first: char| first.is_ascii_alphanumeric());
        if begins && text.len() <= Self::MOST && text.chars().all(allowed) {
            Ok(Self(text))
        } else {
            Err(Wordless)
        }
    }
}

impl From<Word> for String {
    fn from(word: Word) -> Self {
        word.0
    }
}

/// A version of Go, such as `go1.27.5`: the greater, the later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct GoVersion {
    line: (u32, u32),
    stage: Stage,
}

/// How far a line of versions is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Stage {
    /// Before all that is of the line.
    Begun,
    Beta(u32),
    Candidate(u32),
    Released(u32),
}

/// The text is no [`GoVersion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a version of Go, such as go1.27.5")]
#[non_exhaustive]
pub struct BadGoVersion;

impl GoVersion {
    /// Whether `other` is of the same line, as `go1.27.5` and `go1.27.6` are: what
    /// builds with one builds with the other.
    #[must_use]
    pub fn is_beside(self, other: Self) -> bool {
        self.line == other.line
    }

    /// The version that the database of Go's vulnerabilities writes as
    /// `semantic`: `go1.28rc1` for `1.28.0-rc.1`, and what comes before all of
    /// that line for `1.28.0-0`.
    fn of_semantic(semantic: &str) -> Option<Self> {
        let Some((release, early)) = semantic.split_once('-') else {
            return format!("go{semantic}").parse().ok();
        };
        let line = release.strip_suffix(".0").unwrap_or(release);
        let early = if early == "0" { "" } else { early };
        format!("go{line}{}", early.replacen('.', "", 1))
            .parse()
            .ok()
    }
}

/// A number without a sign or a zero ahead of it.
fn number(text: &str) -> Result<u32, BadGoVersion> {
    let plain = text == "0" || !text.starts_with(['0', '+']);
    plain
        .then(|| text.parse().ok())
        .flatten()
        .ok_or(BadGoVersion)
}

impl FromStr for GoVersion {
    type Err = BadGoVersion;

    fn from_str(text: &str) -> Result<Self, BadGoVersion> {
        let text = text.strip_prefix("go").ok_or(BadGoVersion)?;
        let (major, rest) = text.split_once('.').ok_or(BadGoVersion)?;
        let end = rest.find(|letter: char| !letter.is_ascii_digit());
        let (minor, stage) = rest.split_at(end.unwrap_or(rest.len()));
        let stage = if stage.is_empty() {
            Stage::Begun
        } else if let Some(patch) = stage.strip_prefix('.') {
            Stage::Released(number(patch)?)
        } else if let Some(candidate) = stage.strip_prefix("rc") {
            Stage::Candidate(number(candidate)?)
        } else {
            let beta = stage.strip_prefix("beta").ok_or(BadGoVersion)?;
            Stage::Beta(number(beta)?)
        };
        Ok(Self {
            line: (number(major)?, number(minor)?),
            stage,
        })
    }
}

impl fmt::Display for GoVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (major, minor) = self.line;
        write!(f, "go{major}.{minor}")?;
        match self.stage {
            Stage::Begun => Ok(()),
            Stage::Beta(number) => write!(f, "beta{number}"),
            Stage::Candidate(number) => write!(f, "rc{number}"),
            Stage::Released(patch) => write!(f, ".{patch}"),
        }
    }
}

impl TryFrom<String> for GoVersion {
    type Error = BadGoVersion;

    fn try_from(text: String) -> Result<Self, BadGoVersion> {
        text.parse()
    }
}

impl From<GoVersion> for String {
    fn from(version: GoVersion) -> Self {
        version.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{BadGoVersion, GoVersion, Makings};

    fn go(text: &str) -> GoVersion {
        text.parse().unwrap()
    }

    #[test]
    fn versions_of_go_are_in_the_order_they_came() {
        let order = [
            "go1.9.7",
            "go1.27",
            "go1.27beta1",
            "go1.27rc1",
            "go1.27rc2",
            "go1.27.0",
            "go1.27.9",
            "go1.27.10",
            "go1.28",
            "go2.0.0",
        ];
        for pair in order.windows(2) {
            assert!(go(pair[0]) < go(pair[1]), "{pair:?}");
        }
        for text in order {
            assert_eq!(go(text).to_string(), text);
        }
        assert!(go("go1.27.5").is_beside(go("go1.27.6")));
        assert!(!go("go1.27.5").is_beside(go("go1.28.0")));
    }

    #[test]
    fn what_is_no_version_of_go_is_told() {
        for bad in [
            "",
            "go",
            "go1",
            "1.27.5",
            "go1.027.5",
            "go1.27.",
            "go1.27.+5",
            "go1.27.5 ",
            "go1.27x",
            "go1.27rc",
            "go1.27.5-x",
            "go.27.5",
        ] {
            assert_eq!(bad.parse::<GoVersion>(), Err(BadGoVersion), "{bad}");
        }
    }

    #[test]
    fn versions_are_read_as_the_database_writes_them() {
        for (written, version) in [
            ("1.27.6", "go1.27.6"),
            ("1.28.0-0", "go1.28"),
            ("1.28.0-rc.1", "go1.28rc1"),
            ("1.28.0", "go1.28.0"),
        ] {
            assert_eq!(GoVersion::of_semantic(written), Some(go(version)));
        }
        assert_eq!(GoVersion::of_semantic("later"), None);
    }

    #[test]
    fn makings_say_what_they_may() {
        let said = br#"{"go":"go1.27.5","sdk":"v0.3.1","commit":"72e129e4"}"#;
        let makings = Makings::read(said).unwrap();
        assert_eq!(makings.go(), Some(go("go1.27.5")));
        assert_eq!(makings.sdk(), Some("v0.3.1"));
        assert_eq!(makings.commit(), Some("72e129e4"));
        assert_eq!(serde_json::to_vec(&makings).unwrap(), said);
        // Another SDK, or a later one, may say less, or more.
        let less = Makings::read(br#"{"engine":"starling"}"#);
        assert_eq!(less, Some(Makings::default()));
        let long = "a".repeat(129);
        for bad in ["", "--help", "a\nturn=9", "a b", "é", &long] {
            let wrong = serde_json::json!({ "commit": bad }).to_string();
            assert_eq!(Makings::read(wrong.as_bytes()), None, "{bad}");
        }
        assert_eq!(Makings::read(b"go1.27.5"), None);
    }
}
