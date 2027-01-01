//! What each app spent on a shard: the fuel its calls burned, and the
//! bytes its area holds.
//!
//! A shard counts as its commands apply, so every replica counts alike.
//! The bytes of an app are those of each key in its area and its newest
//! value, whoever wrote it; older versions a read may still see are not
//! counted. The fuel is what the app's calls that came to a reply burned,
//! failed or not. A split recounts the bytes each half holds, and leaves
//! the fuel burned so far with the lower half: a shard's fuel is what its
//! calls burned since it began, so the shards of a space together
//! hold what all of them burned.

pub(crate) mod charge;

use std::collections::BTreeMap;
use std::io;

use oleaph_codec::{DecodeError, Reader};

use self::charge::Charge;
use crate::command::app::AppName;
use crate::lifetime::Stored;

/// What an app spent on a shard: see the module docs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spent {
    fuel: u64,
    stored: u64,
}

impl Spent {
    /// `fuel` burned and `stored` bytes held.
    #[must_use]
    pub const fn new(fuel: u64, stored: u64) -> Self {
        Self { fuel, stored }
    }

    /// What this and `other` spent together.
    #[must_use]
    pub const fn plus(self, other: Self) -> Self {
        Self {
            fuel: self.fuel.saturating_add(other.fuel),
            stored: self.stored.saturating_add(other.stored),
        }
    }

    /// The fuel the app's calls burned.
    #[must_use]
    pub const fn fuel(self) -> u64 {
        self.fuel
    }

    /// The bytes the app's area holds: each key and its newest value.
    #[must_use]
    pub const fn stored(self) -> u64 {
        self.stored
    }
}

/// What a key counts against an app, if it does, before a write and after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Recount {
    before: Option<(AppName, u64)>,
    after: Option<(AppName, u64)>,
}

impl Recount {
    /// Before the write, and after.
    pub(crate) fn into_parts(self) -> [Option<(AppName, u64)>; 2] {
        [self.before, self.after]
    }
}

/// What each app spent on a shard, for the apps that spent anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Usage(BTreeMap<AppName, Spent>);

/// The bytes each app's area holds, and no fuel.
impl FromIterator<(AppName, u64)> for Usage {
    fn from_iter<I: IntoIterator<Item = (AppName, u64)>>(iter: I) -> Self {
        let areas = iter.into_iter().filter(|(_, stored)| *stored > 0);
        let spent = areas.map(|(app, stored)| (app, Spent::new(0, stored)));
        Self(spent.collect())
    }
}

impl Usage {
    /// Counts `fuel` burned by a call of `app`.
    pub(crate) fn burned(&mut self, app: &AppName, fuel: u64) {
        if fuel == 0 {
            return;
        }
        let spent = self.0.entry(app.clone()).or_default();
        spent.fuel = spent.fuel.saturating_add(fuel);
    }

    /// Counts a write of `key`, whose newest value was `before`, or none,
    /// and now is `after`: a change to the bytes of the app whose area
    /// holds it, if one does, or of the app a value charges.
    ///
    /// What the key counted, and counts now, if that changed.
    pub(crate) fn wrote(
        &mut self,
        key: &[u8],
        before: Option<&[u8]>,
        after: Option<&[u8]>,
    ) -> Option<Recount> {
        let before = before.and_then(|value| charged(key, value));
        let after = after.and_then(|value| charged(key, value));
        if before == after {
            return None;
        }
        if let Some((app, bytes)) = &before {
            let spent = self.0.entry(app.clone()).or_default();
            spent.stored = spent.stored.saturating_sub(*bytes);
        }
        if let Some((app, bytes)) = &after {
            let spent = self.0.entry(app.clone()).or_default();
            spent.stored = spent.stored.saturating_add(*bytes);
        }
        self.prune();
        Some(Recount { before, after })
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

    /// Counts the fuel that `other`, of another shard, counts here too. The
    /// bytes count where their keys are.
    pub(crate) fn join(&mut self, other: &Self) {
        for (app, spent) in &other.0 {
            self.burned(app, spent.fuel);
        }
    }

    /// Counts what was spent in each of `lanes` since it began as this, on
    /// keys that no other changed.
    pub(crate) fn unite(&mut self, lanes: impl Iterator<Item = Self>) {
        let began = self.clone();
        for lane in lanes {
            // Together first: what one app freed in a lane, it held before.
            for (app, now) in &lane.0 {
                let spent = self.0.entry(app.clone()).or_default();
                *spent = spent.plus(*now);
            }
            for (app, was) in &began.0 {
                let spent = self.0.entry(app.clone()).or_default();
                spent.fuel = spent.fuel.saturating_sub(was.fuel);
                spent.stored = spent.stored.saturating_sub(was.stored);
            }
        }
        self.prune();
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

/// The app `key` and `value`, as the state stores it ([`Stored`]), count
/// against, and how many bytes: those of the key and the stored value in
/// an app's area, or those an entry of the catalog of objects charges
/// ([`Charge`]). `None` when that is none.
pub(crate) fn charged(key: &[u8], value: &[u8]) -> Option<(AppName, u64)> {
    if let Some(app) = AppName::owning(key).and_then(|name| name.parse().ok()) {
        let bytes = u64::try_from(key.len().saturating_add(value.len())).unwrap_or(u64::MAX);
        return Some((app, bytes));
    }
    let value = Stored::read(value)?.value();
    let charge = Charge::of(key, value).filter(|charge| charge.bytes() > 0)?;
    Some((charge.app().clone(), charge.bytes()))
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::{Spent, Usage};

    #[test]
    fn an_area_that_holds_nothing_is_not_counted() {
        let areas = [("cart", 0), ("shop", 11)];
        let usage: Usage = areas
            .into_iter()
            .map(|(app, stored)| (app.parse().unwrap(), stored))
            .collect();
        let spent: Vec<(&str, Spent)> = usage
            .iter()
            .map(|(app, spent)| (app.as_str(), spent))
            .collect();
        assert_eq!(spent, [("shop", Spent::new(0, 11))]);
    }

    /// A key, and the value it held and holds.
    type Write<'a> = (&'a str, [Option<&'a [u8]>; 2]);

    #[test]
    fn what_lanes_spent_adds_up() {
        let (none, one) = (None, Some(b"1".as_slice()));
        let went_on = |mut usage: Usage, fuel: [u64; 2], (key, [before, after]): Write<'_>| {
            for (app, own) in ["cart", "shop"].into_iter().zip(fuel) {
                usage.burned(&app.parse().unwrap(), own);
            }
            let _counted = usage.wrote(key.as_bytes(), before, after);
            usage
        };
        let began = went_on(Usage::default(), [3, 0], ("app/cart/a", [none, one]));
        let lanes = [
            went_on(began.clone(), [0, 2], ("app/cart/a", [one, none])),
            began.clone(),
            went_on(began.clone(), [5, 1], ("app/shop/abc", [none, one])),
        ];
        let mut usage = began;
        usage.unite(lanes.into_iter());
        let spent: Vec<_> = usage.iter().map(|(_, spent)| spent).collect();
        assert_eq!(spent, [Spent::new(8, 0), Spent::new(3, 13)]);
    }

    #[test]
    fn usage_decodes_once_each_in_order_and_never_empty() {
        let mut usage = Usage::default();
        usage.burned(&"cart".parse().unwrap(), 7);
        let _shop = usage.wrote(b"app/shop/k", None, Some(b"v"));
        usage.burned(&"idle".parse().unwrap(), 0);
        let mut out = Vec::new();
        usage.encode(&mut out).unwrap();
        assert_eq!(Usage::decode(&mut Reader::new(&out)), Ok(usage.clone()));
        let spent: Vec<(String, Spent)> = usage
            .iter()
            .map(|(app, spent)| (app.as_str().to_owned(), spent))
            .collect();
        assert_eq!(
            spent,
            [
                ("cart".to_owned(), Spent { fuel: 7, stored: 0 }),
                (
                    "shop".to_owned(),
                    Spent {
                        fuel: 0,
                        stored: 11
                    }
                ),
            ],
            "the key's 10 bytes and the value's 1; nothing burned, nothing kept"
        );
        let mut joined = usage.clone();
        joined.join(&usage);
        let both: Vec<Spent> = joined.iter().map(|(_, each)| each).collect();
        let twice = [Spent::new(14, 0), Spent::new(0, 11)];
        assert_eq!(both, twice, "bytes come with keys");
        let entry = |name: &str, fuel: u64, stored: u64| {
            let mut entry = Vec::new();
            name.parse::<crate::command::app::AppName>()
                .unwrap()
                .encode(&mut entry)
                .unwrap();
            entry.extend_from_slice(&fuel.to_le_bytes());
            entry.extend_from_slice(&stored.to_le_bytes());
            entry
        };
        let read = |entries: &[Vec<u8>]| {
            let count = u32::try_from(entries.len()).unwrap().to_le_bytes();
            Usage::decode(&mut Reader::new(&[&count[..], &entries.concat()].concat()))
        };
        assert!(read(&[entry("a", 1, 0), entry("b", 0, 1)]).is_ok());
        assert_eq!(
            read(&[entry("b", 1, 0), entry("a", 1, 0)]),
            Err(DecodeError::Invalid)
        );
        assert_eq!(
            read(&[entry("a", 1, 0), entry("a", 1, 0)]),
            Err(DecodeError::Invalid)
        );
        assert_eq!(
            read(&[entry("a", 0, 0)]),
            Err(DecodeError::Invalid),
            "nothing spent"
        );
    }
}
