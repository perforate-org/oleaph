//! Limits: how often something may be done.

use std::time::Duration;

use oleaph_data::{Key, Map};

use crate::area::place::millis;
use crate::call::{Query, Update};
use crate::error::Error;
use crate::kept::path::{Path, ScopeKey, Standard};

/// So many takes that a limit remembers each by itself. One that lets more
/// through keeps them in as many parts of its period.
const PARTS: u64 = 64;

/// How often something may be done: `times` within any stretch of time as
/// long as `per`. How often one user may comment, or how often somebody may
/// guess a password.
///
/// It is kept with the app's data, so it holds for all nodes together, and a
/// call that fails has taken nothing. For that each take is a write, and only
/// an [`Update`] takes. One that is turned away writes nothing.
///
/// It never lets more through than it says. One of up to 64 times lets
/// through again at the very moment that a take is `per` old, and one of more
/// may be late by up to a 64th of `per`.
///
/// ```
/// use std::time::Duration;
///
/// use oleaph_procedure::{Error, Limit, Taken, Update};
///
/// /// Whether `user` may comment now, and when not, how long they are to wait.
/// fn may_comment(update: &mut Update<'_>, user: &str) -> Result<Option<Duration>, Error> {
///     let comments = Limit::named("comments", 20, Duration::from_secs(10));
///     Ok(match comments.of(user).take(update)? {
///         Taken::Yes { .. } => None,
///         Taken::No { retry_after } => Some(retry_after),
///     })
/// }
/// ```
#[derive(Debug, Clone)]
pub struct Limit {
    path: Path,
    held: Map<(), Vec<u8>>,
    times: u32,
    per: Duration,
}

/// Whether a [`Limit`] let something through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "it says whether the limit lets it through"]
#[expect(clippy::exhaustive_enums, reason = "there is no third way")]
pub enum Taken {
    /// It did, and counted it.
    Yes {
        /// How many more it would let through now.
        left: u32,
    },
    /// It did not, and counted nothing.
    No {
        /// How long until it would, if nothing else is taken until then.
        retry_after: Duration,
    },
}

impl Limit {
    /// The limit `name`, which lets `times` through within any stretch of
    /// time as long as `per`, counted in milliseconds.
    ///
    /// Both may change from one version of the app to the next: what was taken
    /// before still counts, for as long as it was to when it was taken.
    #[must_use]
    pub fn named(name: &str, times: u32, per: Duration) -> Self {
        Self::at(Path::named(name), times, per)
    }

    /// The limit at `path`.
    pub(crate) fn at(path: Path, times: u32, per: Duration) -> Self {
        Self {
            held: path.holding(Standard::Limit),
            path,
            times,
            per,
        }
    }

    /// The limit for `key`, of as many as there are keys: that of one user.
    /// See [`Scope::of`](crate::Scope::of).
    #[must_use]
    pub fn of<K: ScopeKey + ?Sized>(&self, key: &K) -> Self {
        Self::at(self.path.of(key), self.times, self.per)
    }

    /// The limit in the plot `plot`. See
    /// [`Scope::in_plot`](crate::Scope::in_plot).
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        Self::at(self.path.in_plot(plot), self.times, self.per)
    }

    /// The limit's key: what a procedure that reaches it declares.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        self.held.prefix()
    }

    /// Takes one, if the limit lets it.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or the limit is of no times at all.
    pub fn take(&self, update: &mut Update<'_>) -> Result<Taken, Error> {
        self.take_many(update, 1)
    }

    /// Takes `count` at once, if the limit lets all of them: for what costs
    /// more than something else does.
    ///
    /// # Errors
    ///
    /// When the database refuses it, or `count` is more than the limit ever
    /// lets through.
    pub fn take_many(&self, update: &mut Update<'_>, count: u32) -> Result<Taken, Error> {
        let most = self.times.checked_sub(count).ok_or(Error::BeyondLimit)?;
        let now = update.now();
        let mut takes = self.takes(**update)?;
        let Some(left) = most.checked_sub(takes.count()) else {
            let retry_after = Duration::from_millis(takes.until(most, now, self.length()));
            return Ok(Taken::No { retry_after });
        };
        if count > 0 {
            takes.add(now, count, self.part());
            let _before = update.put_expiring(&self.held, &(), &takes.encode(), self.per)?;
        }
        Ok(Taken::Yes { left })
    }

    /// How many it would let through now.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn left(&self, query: &Query<'_>) -> Result<u32, Error> {
        Ok(self.times.saturating_sub(self.takes(*query)?.count()))
    }

    /// Forgets what was taken, so that it lets all of its times through
    /// again: after the right password, say.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn clear(&self, update: &mut Update<'_>) -> Result<(), Error> {
        let _taken = update.remove(&self.held, &())?;
        Ok(())
    }

    /// The takes that still count.
    fn takes(&self, query: Query<'_>) -> Result<Takes, Error> {
        let held = query.get(&self.held, &())?.unwrap_or_default();
        Ok(Takes::decode(&held, query.now(), self.length()))
    }

    /// How long a take counts, in milliseconds.
    fn length(&self) -> u64 {
        millis(self.per)
    }

    /// How long the parts are whose takes count as one, in milliseconds.
    fn part(&self) -> u64 {
        if u64::from(self.times) <= PARTS {
            1
        } else {
            self.length().div_ceil(PARTS).max(1)
        }
    }
}

/// Takes of about the same moment.
///
/// ```text
/// take: at: u64 | count: u32
/// ```
#[derive(Debug, Clone, Copy)]
struct Take {
    /// When the last of them was, by which all of them go: never too early.
    at: u64,
    count: u32,
}

/// The bytes that a [`Take`] is kept in.
const TAKE: usize = 12;

/// What was taken, the oldest first.
#[derive(Debug)]
struct Takes(Vec<Take>);

impl Takes {
    /// Those of `bytes` that still count at `now`, each for `length`.
    fn decode(bytes: &[u8], now: u64, length: u64) -> Self {
        let takes = bytes.chunks_exact(TAKE).filter_map(|take| {
            Some(Take {
                at: u64::from_le_bytes(*take.first_chunk()?),
                count: u32::from_le_bytes(*take.last_chunk()?),
            })
        });
        Self(
            takes
                .filter(|take| now.saturating_sub(take.at) < length)
                .collect(),
        )
    }

    fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        for take in &self.0 {
            bytes.extend_from_slice(&take.at.to_le_bytes());
            bytes.extend_from_slice(&take.count.to_le_bytes());
        }
        bytes
    }

    fn count(&self) -> u32 {
        self.0
            .iter()
            .fold(0, |sum, take| sum.saturating_add(take.count))
    }

    /// How long after `now` no more than `most` of them count, when each does
    /// for `length`.
    fn until(&self, most: u32, now: u64, length: u64) -> u64 {
        let mut count = self.count();
        let goes = self.0.iter().find(|take| {
            count = count.saturating_sub(take.count);
            count <= most
        });
        goes.map_or(0, |take| take.at.saturating_add(length).saturating_sub(now))
    }

    /// Adds `count` at `now`, to those before in the same `part`.
    fn add(&mut self, now: u64, count: u32, part: u64) {
        let same = |take: &&mut Take| take.at.checked_div(part) == now.checked_div(part);
        if let Some(last) = self.0.last_mut().filter(same) {
            last.at = now;
            last.count = last.count.saturating_add(count);
        } else {
            self.0.push(Take { at: now, count });
        }
    }
}

#[cfg(test)]
mod tests;
