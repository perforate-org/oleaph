//! Which vulnerabilities of Go's standard library an app has that was built
//! with a version of Go, by the [database] that the Go project keeps.
//!
//! Whoever asks reads the pages itself: first the [`Index`], and then the page
//! of each flaw that it [names](Index::may_have).
//!
//! [database]: https://go.dev/doc/security/vuln/database

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::GoVersion;

/// Where the [`Index`] is.
pub const INDEX: &str = "https://vuln.go.dev/index/modules.json";

/// What the database calls the packages that apps are linked with. A flaw of the
/// tools that built an app, its `toolchain`, is not in the app.
const LIBRARY: &str = "stdlib";

/// The page is not as the database writes them.
#[derive(Debug, thiserror::Error)]
#[error("the list of Go's vulnerabilities says something else: {0}")]
#[non_exhaustive]
pub struct Unread(#[from] serde_json::Error);

/// The name of a vulnerability, such as `GO-2026-1234`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FlawId(String);

/// The text is no [`FlawId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not the name of a vulnerability")]
#[non_exhaustive]
pub struct BadFlawId;

impl FlawId {
    /// Where its page is.
    #[must_use]
    pub fn page(&self) -> String {
        format!("https://vuln.go.dev/ID/{}.json", self.0)
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for FlawId {
    type Error = BadFlawId;

    fn try_from(text: String) -> Result<Self, BadFlawId> {
        let plain = |letter: char| letter.is_ascii_alphanumeric() || letter == '-';
        if !text.is_empty() && text.len() <= 32 && text.chars().all(plain) {
            Ok(Self(text))
        } else {
            Err(BadFlawId)
        }
    }
}

impl From<FlawId> for String {
    fn from(id: FlawId) -> Self {
        id.0
    }
}

/// Every vulnerability there is, by its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index(Vec<(FlawId, Option<GoVersion>)>);

impl Index {
    /// That of the page at [`INDEX`].
    ///
    /// # Errors
    ///
    /// When `page` is none.
    pub fn read(page: &[u8]) -> Result<Self, Unread> {
        #[derive(Deserialize)]
        struct Module {
            path: String,
            vulns: Vec<Vulnerability>,
        }
        #[derive(Deserialize)]
        struct Vulnerability {
            id: FlawId,
            /// The last version that fixes it, whatever the line.
            #[serde(default)]
            fixed: String,
        }
        let modules: Vec<Module> = serde_json::from_slice(page)?;
        let of_go = modules.into_iter().filter(|module| module.path == LIBRARY);
        let flaws = of_go.flat_map(|module| module.vulns);
        let flaws = flaws.map(|flaw| (flaw.id, GoVersion::of_semantic(&flaw.fixed)));
        Ok(Self(flaws.collect()))
    }

    /// Those that `version` may have: the [`Page`] of each says whether it does.
    #[must_use]
    pub fn may_have(&self, version: GoVersion) -> BTreeSet<&FlawId> {
        let left = self
            .0
            .iter()
            .filter(|(_, fixed)| fixed.is_none_or(|fixed| version < fixed));
        left.map(|(id, _)| id).collect()
    }
}

/// What the database says of one vulnerability, in the format of
/// <https://ossf.github.io/osv-schema>.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Page {
    #[serde(default)]
    summary: String,
    withdrawn: Option<String>,
    #[serde(default)]
    affected: Vec<Affected>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Affected {
    package: Package,
    #[serde(default)]
    ranges: Vec<Span>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Package {
    name: String,
}

/// Where versions with the flaw begin and end, one after another.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Span {
    #[serde(default)]
    events: Vec<Event>,
}

/// Where versions with the flaw begin, or where they end.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Event {
    introduced: Option<String>,
    fixed: Option<String>,
}

/// A vulnerability that an app has by the version of Go it was built with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Flaw {
    id: FlawId,
    summary: String,
    /// The version of the same line that has it no more, if there is one.
    fixed: Option<GoVersion>,
}

impl Flaw {
    /// Its name.
    #[must_use]
    pub const fn id(&self) -> &FlawId {
        &self.id
    }

    /// What it is.
    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// The version of the same line that has it no more, if there is one.
    #[must_use]
    pub const fn fixed(&self) -> Option<GoVersion> {
        self.fixed
    }
}

impl Page {
    /// That of the bytes `page`.
    ///
    /// # Errors
    ///
    /// When they are none.
    pub fn read(page: &[u8]) -> Result<Self, Unread> {
        Ok(serde_json::from_slice(page)?)
    }

    /// The vulnerability `id`, which this is the page of, as `version` has it,
    /// if it does.
    #[must_use]
    pub fn of(&self, id: &FlawId, version: GoVersion) -> Option<Flaw> {
        if self.withdrawn.is_some() {
            return None;
        }
        let of_go = |affected: &&Affected| affected.package.name == LIBRARY;
        let mut spans = self.affected.iter().filter(of_go).flat_map(|of| &of.ranges);
        let fixed = match spans.find_map(|span| span.around(version))? {
            End::Before(fixed) => Some(fixed),
            End::Open => None,
        };
        Some(Flaw {
            id: id.clone(),
            summary: self.summary.clone(),
            fixed: fixed.filter(|fixed| fixed.is_beside(version)),
        })
    }
}

/// Where the versions with a flaw end.
enum End {
    /// Before this one.
    Before(GoVersion),
    /// Nowhere yet.
    Open,
}

impl Span {
    /// Where the versions with the flaw end that `version` is of, if it is of
    /// any.
    fn around(&self, version: GoVersion) -> Option<End> {
        let mut within = false;
        for event in &self.events {
            if let Some(at) = &event.introduced {
                // The first of all is written as `0`.
                within = GoVersion::of_semantic(at).is_none_or(|at| at <= version);
            }
            let Some(at) = &event.fixed else { continue };
            match GoVersion::of_semantic(at) {
                Some(fixed) if within && version < fixed => return Some(End::Before(fixed)),
                _ => within = false,
            }
        }
        within.then_some(End::Open)
    }
}

/// The least version of the line of those that have `flaws` which has none of them: `None`
/// when they are not all fixed in that line, or are none.
#[must_use]
pub fn fix(flaws: &[Flaw]) -> Option<GoVersion> {
    let fixed: Option<Vec<GoVersion>> = flaws.iter().map(Flaw::fixed).collect();
    fixed?.into_iter().max()
}

#[cfg(test)]
mod tests;
