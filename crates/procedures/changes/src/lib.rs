//! The changes of the versions that an app is given: when each was made, by
//! whom, and where the version came from. Crash fault tolerant spaces keep them
//! in the records of the meta shard, and a Byzantine fault tolerant shard in
//! its ledger.

use std::fmt;
use std::str::FromStr;

use oleaph_crypto::Principal;
use oleaph_jobs::{Origin, PublisherId};
use oleaph_rollout::{SHADOW, Tally};
use oleaph_storage::{Edition, Pausing, Share};

/// What an entry says was done with its version.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Change {
    /// It was put, and runs from then on.
    Live,
    /// It was put beside the one that runs, to be tried.
    Tried,
    /// It was kept, and runs from then on: the app went back to it, or it had
    /// been tried.
    Switched,
    /// This share of the people get it from then on: some, or everybody at the
    /// end. Nobody does while it is tried in the shadow.
    Shared(Share),
    /// Some people got it, and nobody does from then on.
    Stopped,
    /// As many people get it as before, and no more do by themselves.
    Held,
    /// It goes on to more people, after it was held.
    Resumed,
    /// It ran while what nobody may ask the app changed so.
    Pausing(Pausing),
}

/// Who changed the versions of an app.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Author {
    /// The operator, at the console of a node.
    Operator,
    /// The controller whose key has this principal.
    Controller(Principal),
    /// A job of the publisher with this number, which may be one no more.
    Publisher(PublisherId, Origin),
    /// Nobody: a version on its way took its next step, was held or was
    /// stopped by itself, when it and the one before had failed so many.
    Rollout(Tally),
    /// Nobody: enough members of a shard's committee found this of a version on
    /// its way. Each knows only whom it answered itself, so no count is told.
    Committee(Verdict),
}

/// What the members of a committee found of a version on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Verdict {
    /// It may take its next step.
    Onward,
    /// It fails more people than the version before.
    Failing,
    /// Another shard of the space stopped it.
    Elsewhere,
}

/// One change of an app's versions.
///
/// Its text form is a line: when, in seconds since 1970, `live`, `tried`,
/// `switched`, `stopped`, `held`, `resumed`, `shadow`, a share such as `5%` or
/// a [`Pausing`], the version,
/// and `operator`, `controller <principal>`, `publisher <number>` and where
/// the version [came from](Origin), `rollout` and a [`Tally`], or `committee`
/// and `onward`, `failing` or `elsewhere`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Entry {
    at: u64,
    change: Change,
    version: Edition,
    by: Author,
}

/// The text tells of no change of an app's versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a change of an app's versions")]
#[non_exhaustive]
pub struct BadEntry;

impl Entry {
    /// That `by` made `change` with `version` at `at`, in seconds since 1970.
    #[must_use]
    pub fn new(at: u64, (change, version): (Change, Edition), by: Author) -> Self {
        Self {
            at,
            change,
            version,
            by,
        }
    }

    /// When it was made, in seconds since 1970, by the clock
    /// of the shard that keeps the entry.
    #[must_use]
    pub const fn at(&self) -> u64 {
        self.at
    }

    /// What was done with the version.
    #[must_use]
    pub const fn change(&self) -> &Change {
        &self.change
    }

    /// The version.
    #[must_use]
    pub const fn version(&self) -> Edition {
        self.version
    }

    /// Who did it.
    #[must_use]
    pub const fn by(&self) -> &Author {
        &self.by
    }
}

const LIVE: &str = "live";
const TRIED: &str = "tried";
const SWITCHED: &str = "switched";
const STOPPED: &str = "stopped";
const HELD: &str = "held";
const RESUMED: &str = "resumed";
const OPERATOR: &str = "operator";
const CONTROLLER: &str = "controller";
const PUBLISHER: &str = "publisher";
const ROLLOUT: &str = "rollout";
const COMMITTEE: &str = "committee";
const ONWARD: &str = "onward";
const FAILING: &str = "failing";
const ELSEWHERE: &str = "elsewhere";

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Live => LIVE,
            Self::Tried => TRIED,
            Self::Switched => SWITCHED,
            Self::Shared(Share::NOBODY) => SHADOW,
            Self::Shared(share) => return share.fmt(f),
            Self::Stopped => STOPPED,
            Self::Held => HELD,
            Self::Resumed => RESUMED,
            Self::Pausing(pausing) => return pausing.fmt(f),
        })
    }
}

impl FromStr for Change {
    type Err = BadEntry;

    fn from_str(text: &str) -> Result<Self, BadEntry> {
        match text {
            LIVE => Ok(Self::Live),
            TRIED => Ok(Self::Tried),
            SWITCHED => Ok(Self::Switched),
            STOPPED => Ok(Self::Stopped),
            HELD => Ok(Self::Held),
            RESUMED => Ok(Self::Resumed),
            SHADOW => Ok(Self::Shared(Share::NOBODY)),
            other => {
                let shared = other.parse().map(Self::Shared);
                shared.or_else(|_| other.parse().map(Self::Pausing).map_err(|_| BadEntry))
            }
        }
    }
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Onward => ONWARD,
            Self::Failing => FAILING,
            Self::Elsewhere => ELSEWHERE,
        })
    }
}

impl FromStr for Verdict {
    type Err = BadEntry;

    fn from_str(text: &str) -> Result<Self, BadEntry> {
        match text {
            ONWARD => Ok(Self::Onward),
            FAILING => Ok(Self::Failing),
            ELSEWHERE => Ok(Self::Elsewhere),
            _ => Err(BadEntry),
        }
    }
}

impl fmt::Display for Author {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Operator => f.write_str(OPERATOR),
            Self::Controller(principal) => write!(f, "{CONTROLLER} {principal}"),
            Self::Publisher(id, origin) => write!(f, "{PUBLISHER} {id} {origin}"),
            Self::Rollout(tally) => write!(f, "{ROLLOUT} {tally}"),
            Self::Committee(verdict) => write!(f, "{COMMITTEE} {verdict}"),
        }
    }
}

impl FromStr for Author {
    type Err = BadEntry;

    fn from_str(text: &str) -> Result<Self, BadEntry> {
        let author = || match text.split_once(' ') {
            None => (text == OPERATOR).then_some(Self::Operator),
            Some((CONTROLLER, principal)) => principal.parse().ok().map(Self::Controller),
            Some((ROLLOUT, tally)) => tally.parse().ok().map(Self::Rollout),
            Some((COMMITTEE, verdict)) => verdict.parse().ok().map(Self::Committee),
            Some((PUBLISHER, rest)) => {
                let (id, origin) = rest.split_once(' ')?;
                Some(Self::Publisher(id.parse().ok()?, origin.parse().ok()?))
            }
            Some(_) => None,
        };
        author().ok_or(BadEntry)
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            at,
            change,
            version,
            by,
        } = self;
        write!(f, "{at} {change} {version} {by}")
    }
}

impl FromStr for Entry {
    type Err = BadEntry;

    fn from_str(text: &str) -> Result<Self, BadEntry> {
        let mut words = text.splitn(4, ' ');
        let mut word = || words.next().ok_or(BadEntry);
        Ok(Self {
            at: word()?.parse().map_err(|_| BadEntry)?,
            change: word()?.parse()?,
            version: word()?.parse().map_err(|_| BadEntry)?,
            by: word()?.parse()?,
        })
    }
}

/// The changes of an app's versions that are still told, the newest first.
///
/// Their text form has a line for each [`Entry`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History(Vec<Entry>);

impl History {
    /// That of these entries, the newest first.
    #[must_use]
    pub const fn new(entries: Vec<Entry>) -> Self {
        Self(entries)
    }

    /// Each, the newest first.
    #[must_use]
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Entry> {
        self.0.iter()
    }
}

impl fmt::Display for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.iter().try_for_each(|entry| writeln!(f, "{entry}"))
    }
}

impl FromStr for History {
    type Err = BadEntry;

    fn from_str(text: &str) -> Result<Self, BadEntry> {
        let entries: Result<_, _> = text.lines().map(str::parse).collect();
        entries.map(Self)
    }
}

#[cfg(test)]
mod tests;
