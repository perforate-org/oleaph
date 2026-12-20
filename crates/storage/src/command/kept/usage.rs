//! What each app spent on a shard: the fuel its calls burned, and the
//! bytes its space holds.
//!
//! A shard counts as its commands apply, so every replica counts alike.
//! The bytes of an app are those of each key in its space and its newest
//! value, whoever wrote it; older versions a read may still see are not
//! counted. The fuel is what the app's calls that came to a reply burned,
//! failed or not. A split recounts the bytes each half holds, and leaves
//! the fuel burned so far with the lower half: a shard's fuel is what its
//! calls burned since it began, so the shards of a namespace together
//! hold what all of them burned.

use std::collections::BTreeMap;
use std::io;

use oleaph_codec::{DecodeError, Reader};

use crate::command::install::AppName;

/// What an app spent on a shard: see the module docs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spent {
    fuel: u64,
    stored: u64,
}

impl Spent {
    /// The fuel the app's calls burned.
    #[must_use]
    pub const fn fuel(self) -> u64 {
        self.fuel
    }

    /// The bytes the app's space holds: each key and its newest value.
    #[must_use]
    pub const fn stored(self) -> u64 {
        self.stored
    }
}

/// What each app spent on a shard, for the apps that spent anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Usage(BTreeMap<AppName, Spent>);

impl Usage {
    /// Nothing spent.
    pub(crate) const EMPTY: Self = Self(BTreeMap::new());

    /// Counts `fuel` burned by a call of `app`.
    pub(crate) fn burned(&mut self, app: &AppName, fuel: u64) {
        if fuel == 0 {
            return;
        }
        let spent = self.0.entry(app.clone()).or_default();
        spent.fuel = spent.fuel.saturating_add(fuel);
    }

    /// Counts a write of `key`, whose newest value took `before` bytes,
    /// or none, and now takes `after`: a change to the bytes of the app
    /// whose space holds it, if one does.
    pub(crate) fn wrote(&mut self, key: &[u8], before: Option<usize>, after: Option<usize>) {
        let Some(app) = owner(key) else {
            return;
        };
        let weight = |value: Option<usize>| value.map_or(0, |value| weigh(key, value));
        let (before, after) = (weight(before), weight(after));
        if before == after {
            return;
        }
        let spent = self.0.entry(app).or_default();
        spent.stored = spent.stored.saturating_sub(before).saturating_add(after);
        self.prune();
    }

    /// What the half of a split that holds the keys `moved` counts keeps:
    /// their bytes, which this half no longer holds, and no fuel.
    pub(crate) fn split_off(&mut self, moved: Self) -> Self {
        for (app, gone) in &moved.0 {
            if let Some(spent) = self.0.get_mut(app) {
                spent.stored = spent.stored.saturating_sub(gone.stored);
            }
        }
        self.prune();
        moved
    }

    /// What each app spent, in name order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&AppName, Spent)> {
        self.0.iter().map(|(app, spent)| (app, *spent))
    }

    /// Forgets the apps that spent nothing.
    fn prune(&mut self) {
        self.0.retain(|_, spent| *spent != Spent::default());
    }

    /// Writes `count u32 | (app | fuel u64 | stored u64)*` in name order.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (app, spent) in &self.0 {
            app.encode(out).map_err(io::Error::other)?;
            out.extend_from_slice(&spent.fuel.to_le_bytes());
            out.extend_from_slice(&spent.stored.to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`Usage::encode`] wrote.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Invalid`] when the apps are out of order, or one
    /// spent nothing.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut usage: BTreeMap<AppName, Spent> = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let app = AppName::decode(reader)?;
            let spent = Spent {
                fuel: reader.read()?,
                stored: reader.read()?,
            };
            let in_order = usage
                .last_key_value()
                .is_none_or(|(before, _)| *before < app);
            if !in_order || spent == Spent::default() {
                return Err(DecodeError::Invalid);
            }
            let _new = usage.insert(app, spent);
        }
        Ok(Self(usage))
    }
}

/// The app whose space holds `key`, if one may.
fn owner(key: &[u8]) -> Option<AppName> {
    AppName::owning(key)?.parse().ok()
}

/// The bytes `key` and a value of `value` bytes take.
fn weigh(key: &[u8], value: usize) -> u64 {
    u64::try_from(key.len().saturating_add(value)).unwrap_or(u64::MAX)
}
