//! Which values of the shard's apps may still be in another format than the
//! app writes now, and how fast the shard rewrites them.
//!
//! When the format changes, all of the app's keys here count as not looked at,
//! and so do those that come from another shard later. The shard looks at them
//! in key order, some for each command that says so
//! ([`Install::Rewriting`](crate::Install::Rewriting)), and forgets what it
//! looked at. `specs/shapes` checks that no value of before is left then.

use std::collections::BTreeMap;
use std::fmt;
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_data::Format;

use crate::command::install::AppName;
use crate::span::{End, Span, Spans};

/// How many values the app is given at first.
const FIRST: u32 = 16;

/// How many it is given at most.
const MOST: u32 = 512;

/// The fuel that one command is to burn: a few milliseconds, for which the
/// shard's other writes wait. How much a value takes is the app's, so it is
/// given more or fewer of them until it burns about this.
const AIM: u64 = 10_000_000;

/// The tag of a rewriting that goes on.
const GOES: u8 = 0;
/// The tag of one that a value stopped.
const AT_VALUE: u8 = 1;
/// The tag of one that a change stopped.
const AT_CHANGE: u8 = 2;

/// What an app could not do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Snag {
    /// Rewrite the value of this key.
    Value(Vec<u8>),
    /// What the change to this format does once.
    Change(Format),
}

/// Where that was, as in ``at the value of `orders/7` ``.
impl fmt::Display for Snag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(key) => write!(f, "at the value of `{}`", key.escape_ascii()),
            Self::Change(format) => write!(f, "at the change to format {format}"),
        }
    }
}

/// Why the rewriting of an app's values stopped: it goes on once another
/// version of the app runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    at: Snag,
    reason: Vec<u8>,
}

impl Stopped {
    /// At `at`, for the `reason` that the app gave, or the shard.
    pub(crate) const fn new(at: Snag, reason: Vec<u8>) -> Self {
        Self { at, reason }
    }

    /// What the app could not do.
    #[must_use]
    pub const fn at(&self) -> &Snag {
        &self.at
    }

    /// Why, as the app or the shard says.
    #[must_use]
    pub fn reason(&self) -> &[u8] {
        &self.reason
    }
}

/// How far a shard is with the values of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewriting {
    /// The keys not looked at.
    left: Spans,
    /// How many values the app is given next.
    pace: u32,
    stopped: Option<Stopped>,
}

impl Rewriting {
    /// The keys whose values may be in another format.
    #[must_use]
    pub const fn left(&self) -> &Spans {
        &self.left
    }

    /// What it stopped at, if it did.
    #[must_use]
    pub const fn stopped(&self) -> Option<&Stopped> {
        self.stopped.as_ref()
    }

    /// How many values the app is given next, at most.
    pub(crate) const fn pace(&self) -> u32 {
        self.pace
    }
}

/// The apps of a shard that have values to look at, each with how far it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Rewritings(BTreeMap<AppName, Rewriting>);

impl Rewritings {
    /// How far the shard is with `app`, if it has any of its values left.
    pub(super) fn of(&self, app: &AppName) -> Option<&Rewriting> {
        self.0.get(app)
    }

    /// Every app with values left, in name order.
    pub(super) fn iter(&self) -> impl Iterator<Item = (&AppName, &Rewriting)> {
        self.0.iter()
    }

    /// None of the values of `app` was looked at.
    pub(super) fn begin(&mut self, app: &AppName) {
        self.add(app, &app.keys());
        self.resume(app);
    }

    /// Those of `app` in `span` were not looked at.
    pub(super) fn add(&mut self, app: &AppName, span: &Spans) {
        let came = app.keys().within(span);
        if came.is_empty() {
            return;
        }
        let new = || Rewriting {
            left: Spans::default(),
            pace: FIRST,
            stopped: None,
        };
        let kept = self.0.entry(app.clone()).or_insert_with(new);
        came.iter().for_each(|part| kept.left.insert(&part));
    }

    /// Goes on with `app`, if it stopped, as another version runs.
    pub(super) fn resume(&mut self, app: &AppName) {
        if let Some(kept) = self.0.get_mut(app) {
            kept.pace = FIRST;
            kept.stopped = None;
        }
    }

    /// Puts `rewriting` in the place of how far the shard is with `app`.
    pub(super) fn restore(&mut self, app: &AppName, rewriting: Option<Rewriting>) {
        let _was = match rewriting {
            Some(rewriting) => self.0.insert(app.clone(), rewriting),
            None => self.0.remove(app),
        };
    }

    /// The values of `app` in `span` are in its format, which took `burned`
    /// fuel.
    pub(super) fn looked(&mut self, app: &AppName, span: &Span, burned: u64) {
        if let Some(kept) = self.0.get_mut(app) {
            kept.left = kept.left.without(&Spans::from(span));
            kept.pace = match burned {
                0 => kept.pace,
                _ if burned > AIM => kept.pace.div_ceil(2),
                _ if burned < AIM.div_euclid(2) => kept.pace.saturating_mul(2).min(MOST),
                _ => kept.pace,
            };
        }
        self.0.retain(|_, kept| !kept.left.is_empty());
    }

    /// The app could not rewrite the `given` values that it was given at once:
    /// it is given fewer, or stops as `stopped` says when there was only one.
    pub(super) fn faltered(&mut self, app: &AppName, given: u32, stopped: Stopped) {
        let Some(kept) = self.0.get_mut(app) else {
            return;
        };
        match given.div_euclid(2) {
            0 => kept.stopped = Some(stopped),
            fewer => kept.pace = fewer,
        }
    }

    /// The shard holds the keys of `span` no more.
    pub(super) fn give(&mut self, span: &Span) {
        let gone = Spans::from(span);
        for kept in self.0.values_mut() {
            kept.left = kept.left.without(&gone);
        }
        self.0.retain(|_, kept| !kept.left.is_empty());
    }

    /// What is left of the keys from `at` on, which go to another shard.
    pub(super) fn split_off(&mut self, at: &[u8]) -> Self {
        let mut moved = self.clone();
        if let Some(before) = Span::new(Vec::new(), End::Before(at.to_vec())) {
            moved.give(&before);
        }
        if let Some(from) = Span::new(at.to_vec(), End::Unbounded) {
            self.give(&from);
        }
        moved
    }

    /// Appends `count u32 | (app | left | pace u32 | stopped)*` in name order,
    /// where `stopped` is `0`, `1 | key | reason` or `2 | format u32 |
    /// reason`.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (app, kept) in &self.0 {
            app.encode(out).map_err(io::Error::other)?;
            kept.left.encode(out)?;
            out.extend_from_slice(&kept.pace.to_le_bytes());
            let Some(stopped) = &kept.stopped else {
                out.push(GOES);
                continue;
            };
            match &stopped.at {
                Snag::Value(key) => {
                    out.push(AT_VALUE);
                    put_bytes(out, key).map_err(io::Error::other)?;
                }
                Snag::Change(format) => {
                    out.push(AT_CHANGE);
                    out.extend_from_slice(&format.get().to_le_bytes());
                }
            }
            put_bytes(out, &stopped.reason).map_err(io::Error::other)?;
        }
        Ok(())
    }

    /// Reads what [`Rewritings::encode`] wrote off the front of `reader`.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut all: BTreeMap<AppName, Rewriting> = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let app = AppName::decode(reader)?;
            let left = Spans::decode(reader)?;
            let pace = reader.read()?;
            let at = match reader.read::<u8>()? {
                GOES => None,
                AT_VALUE => Some(Snag::Value(reader.bytes()?.to_vec())),
                AT_CHANGE => Some(Snag::Change(Format::new(reader.read()?))),
                other => return Err(DecodeError::Tag(other)),
            };
            let stopped = match at {
                None => None,
                Some(at) => Some(Stopped::new(at, reader.bytes()?.to_vec())),
            };
            let last = all.last_key_value();
            let in_order = last.is_none_or(|(before, _)| *before < app);
            if !in_order || left.is_empty() || !(1..=MOST).contains(&pace) {
                return Err(DecodeError::Invalid);
            }
            let rewriting = Rewriting {
                left,
                pace,
                stopped,
            };
            let _new = all.insert(app, rewriting);
        }
        Ok(Self(all))
    }
}

#[cfg(test)]
mod tests;
