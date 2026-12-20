//! What apps spend: what each shard's leader reports its apps spent
//! there, kept per shard, and, for each app with limits, the fuel it had
//! burned when the day of its latest report began.
//!
//! ```text
//! spent/<id u32 BE><shard u64 BE><name>
//!                         fuel u64 LE | stored u64 LE
//! window/<id u32 BE><name> day u64 LE | fuel u64 LE
//! ```

use std::io;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::{AppName, Spent};

use super::{limits_key, name, named_key};

/// The prefix of every app's spending's key.
pub(super) const SPENT: &[u8] = b"spent/";
/// The first key after every app's spending's.
pub(super) const SPENT_END: &[u8] = b"spent0";
/// The prefix of every app's window's key.
pub(super) const WINDOWS: &[u8] = b"window/";
/// The first key after every app's window's.
pub(super) const WINDOWS_END: &[u8] = b"window0";

/// A day, counted from the first of the Unix epoch, in UTC: the period
/// whose fuel an app's [`Limits`](oleaph_storage::Limits) bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Day(u64);

impl Day {
    /// The length of a day, in milliseconds.
    const MILLIS: u64 = 86_400_000;

    /// The `count`th day after the first of the epoch.
    #[must_use]
    pub const fn new(count: u64) -> Self {
        Self(count)
    }

    /// The day `millis` milliseconds after the epoch began falls on.
    #[must_use]
    pub fn at(millis: u64) -> Self {
        Self(millis.checked_div(Self::MILLIS).unwrap_or(0))
    }

    /// The day it is now, by this machine's clock: the first of the epoch
    /// if the clock reads earlier.
    #[must_use]
    pub fn today() -> Self {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Self::at(u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
    }

    /// How many days after the first of the epoch.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// What the apps of a shard spent there, as its leader reports it on a
/// day: see [`Spent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spending {
    namespace: NamespaceId,
    shard: ShardId,
    day: Day,
    apps: Vec<(AppName, Spent)>,
}

impl Spending {
    /// What `apps` spent on `shard` of `namespace`, each named once, as
    /// reported on `day`.
    #[must_use]
    pub fn new(
        (namespace, shard): (NamespaceId, ShardId),
        day: Day,
        apps: impl IntoIterator<Item = (AppName, Spent)>,
    ) -> Self {
        let mut apps: Vec<_> = apps.into_iter().collect();
        apps.sort_by(|(one, _), (other, _)| one.cmp(other));
        apps.dedup_by(|(one, _), (other, _)| one == other);
        Self {
            namespace,
            shard,
            day,
            apps,
        }
    }

    /// The day of the report.
    #[must_use]
    pub const fn day(&self) -> Day {
        self.day
    }

    /// The namespace of the shard.
    #[must_use]
    pub const fn namespace(&self) -> NamespaceId {
        self.namespace
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// What each app spent, by name.
    pub fn apps(&self) -> impl Iterator<Item = (&AppName, Spent)> {
        self.apps.iter().map(|(app, spent)| (app, *spent))
    }

    /// Writes `namespace u32 | shard u64 | day u64 | count u32 | (name |
    /// fuel u64 | stored u64)*`, the names in order.
    ///
    /// # Errors
    ///
    /// When a name or the count is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.namespace.get().to_le_bytes());
        out.extend_from_slice(&self.shard.get().to_le_bytes());
        out.extend_from_slice(&self.day.get().to_le_bytes());
        let count = u32::try_from(self.apps.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (app, spent) in &self.apps {
            put_bytes(out, app.as_str().as_bytes())?;
            out.extend_from_slice(&spent.fuel().to_le_bytes());
            out.extend_from_slice(&spent.stored().to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`Spending::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is cut short, a name is no app's, or the names are out
    /// of order.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let namespace = NamespaceId::new(reader.read()?);
        let shard = ShardId::new(reader.read()?);
        let day = Day::new(reader.read()?);
        let mut apps: Vec<(AppName, Spent)> = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let app: AppName = std::str::from_utf8(reader.bytes()?)
                .map_err(|_| DecodeError::Invalid)?
                .parse()
                .map_err(|_| DecodeError::Invalid)?;
            if apps.last().is_some_and(|(last, _)| *last >= app) {
                return Err(DecodeError::Invalid);
            }
            let spent = Spent::new(reader.read()?, reader.read()?);
            apps.push((app, spent));
        }
        Ok(Self {
            namespace,
            shard,
            day,
            apps,
        })
    }
}

/// The fuel an app had burned on all its namespace's shards when the day
/// of its latest report began: what it burned that day is what it burned
/// since.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Window {
    day: Day,
    base: u64,
}

impl Window {
    /// Of `burned`, all the fuel an app burned, what it burned on `today`.
    pub(super) const fn burned_on(self, today: Day, burned: u64) -> u64 {
        if self.day.get() == today.get() {
            burned.saturating_sub(self.base)
        } else {
            0
        }
    }

    /// `day u64 LE | fuel u64 LE`.
    pub(super) fn encode(self) -> Vec<u8> {
        [self.day.get().to_le_bytes(), self.base.to_le_bytes()].concat()
    }

    /// Reads what [`Window::encode`] wrote.
    pub(super) fn decode(value: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(value);
        let window = Self {
            day: Day::new(reader.read()?),
            base: reader.read()?,
        };
        reader.finish()?;
        Ok(window)
    }
}

/// Records `spending` in `txn` in place of what the shard's leader
/// reported before, an app that spent nothing there keeping no record,
/// and begins the day of its report for each app with limits whose
/// latest report was on an earlier day: whether that changes anything.
///
/// # Errors
///
/// When `txn` cannot read the records before.
pub(crate) fn spend(
    txn: &mut impl Transaction,
    spending: &Spending,
) -> oleaph_consensus::Result<bool> {
    let rolled = roll(txn, spending)?;
    let shard = shard_prefix(spending.namespace(), spending.shard());
    let past = [shard.as_slice(), &[0xFF]].concat();
    let before = txn.range(Bound::Included(&shard), Bound::Excluded(&past))?;
    let after: Vec<(Vec<u8>, Vec<u8>)> = spending
        .apps()
        .map(|(app, spent)| {
            let key = [shard.as_slice(), app.as_str().as_bytes()].concat();
            let value = [spent.fuel().to_le_bytes(), spent.stored().to_le_bytes()].concat();
            (key, value)
        })
        .collect();
    if before == after {
        return Ok(rolled);
    }
    for (key, _) in before {
        txn.delete(key);
    }
    for (key, value) in after {
        txn.put(key, value);
    }
    Ok(true)
}

/// Begins the day of `spending` for each app it names that has limits
/// and whose window is of an earlier day, from the fuel the app burned on
/// all the namespace's shards before: whether any began.
fn roll(txn: &mut impl Transaction, spending: &Spending) -> oleaph_consensus::Result<bool> {
    let (namespace, day) = (spending.namespace(), spending.day());
    let mut rolled = false;
    for (app, _) in spending.apps() {
        if txn.get(&limits_key(namespace, app))?.is_none() {
            continue;
        }
        let key = window_key(namespace, app);
        let window = txn.get(&key)?.and_then(|value| Window::decode(&value).ok());
        if window.is_some_and(|window| window.day == day) {
            continue;
        }
        let base = burned(txn, namespace, app)?;
        txn.put(key, Window { day, base }.encode());
        rolled = true;
    }
    Ok(rolled)
}

/// The fuel `app` burned on all the shards of `namespace`, as their
/// leaders last reported.
fn burned(
    txn: &mut impl Transaction,
    namespace: NamespaceId,
    app: &AppName,
) -> oleaph_consensus::Result<u64> {
    let first = [SPENT, &namespace.get().to_be_bytes()].concat();
    let past = namespace.get().checked_add(1).map_or_else(
        || SPENT_END.to_vec(),
        |next| [SPENT, &next.to_be_bytes()].concat(),
    );
    let mut burned = 0_u64;
    for (key, value) in txn.range(Bound::Included(&first), Bound::Excluded(&past))? {
        let spent = spent_by(&key)
            .and_then(|(_, by)| Ok((by, spent_of(&value)?)))
            .ok()
            .filter(|(by, _)| by == app);
        if let Some((_, spent)) = spent {
            burned = burned.saturating_add(spent.fuel());
        }
    }
    Ok(burned)
}

/// The key of the window of the app `app` of the namespace `namespace`.
pub(super) fn window_key(namespace: NamespaceId, app: &AppName) -> Vec<u8> {
    named_key(WINDOWS, namespace, app)
}

/// The prefix of the keys of what the apps of `namespace` spent on
/// `shard`.
fn shard_prefix(namespace: NamespaceId, shard: ShardId) -> Vec<u8> {
    [
        SPENT,
        &namespace.get().to_be_bytes(),
        &shard.get().to_be_bytes(),
    ]
    .concat()
}

/// The namespace and the app whose spending's key is `key`.
pub(super) fn spent_by(key: &[u8]) -> Result<(NamespaceId, AppName), DecodeError> {
    let rest = key.strip_prefix(SPENT).ok_or(DecodeError::Invalid)?;
    let (id, rest) = rest.split_first_chunk::<4>().ok_or(DecodeError::Invalid)?;
    let (_shard, app) = rest.split_first_chunk::<8>().ok_or(DecodeError::Invalid)?;
    Ok((NamespaceId::new(u32::from_be_bytes(*id)), name(app)?))
}

/// What a spending record holds.
pub(super) fn spent_of(value: &[u8]) -> Result<Spent, DecodeError> {
    let (fuel, stored) = value.split_first_chunk::<8>().ok_or(DecodeError::Invalid)?;
    let stored: [u8; 8] = stored.try_into().map_err(|_| DecodeError::Invalid)?;
    Ok(Spent::new(
        u64::from_le_bytes(*fuel),
        u64::from_le_bytes(stored),
    ))
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_shard::{NamespaceId, ShardId};

    use super::{Day, Spending, Window};

    #[test]
    fn a_day_runs_from_midnight_to_midnight() {
        assert_eq!(Day::at(0), Day::new(0));
        assert_eq!(Day::at(86_399_999), Day::new(0));
        assert_eq!(Day::at(86_400_000), Day::new(1));
        assert_eq!(Day::at(1_766_188_800_000).get(), 20_442, "2025-12-20");
        assert!(Day::today() > Day::new(20_442), "today is later than that");
    }

    #[test]
    fn a_window_counts_only_its_own_day() {
        let window = Window {
            day: Day::new(3),
            base: 10,
        };
        assert_eq!(window.burned_on(Day::new(3), 15), 5);
        assert_eq!(window.burned_on(Day::new(4), 15), 0, "a later day");
        assert_eq!(window.burned_on(Day::new(3), 5), 0, "never below");
        assert_eq!(Window::decode(&window.encode()), Ok(window));
        assert_eq!(Window::decode(&[0; 15]).err(), Some(DecodeError::Truncated));
        assert!(Window::decode(&[0; 17]).is_err(), "too long");
    }

    #[test]
    fn spending_names_each_app_once_in_order() {
        let spent = |fuel| oleaph_storage::Spent::new(fuel, 0);
        let named = |name: &str| name.parse::<oleaph_storage::AppName>().unwrap();
        let spending = Spending::new(
            (NamespaceId::new(2), ShardId::new(3)),
            Day::new(4),
            [
                (named("shop"), spent(1)),
                (named("cart"), spent(2)),
                (named("shop"), spent(3)),
            ],
        );
        let once: Vec<_> = spending
            .apps()
            .map(|(app, used)| (app.as_str(), used.fuel()))
            .collect();
        assert_eq!(once, [("cart", 2), ("shop", 1)]);
        let mut out = Vec::new();
        spending.encode(&mut out).unwrap();
        assert_eq!(
            Spending::decode(&mut oleaph_codec::Reader::new(&out)),
            Ok(spending)
        );
        let entry = |name: &str| {
            [
                &u32::try_from(name.len()).unwrap().to_le_bytes()[..],
                name.as_bytes(),
                &[0; 16],
            ]
            .concat()
        };
        let listed = |apps: &[&str]| {
            let entries: Vec<u8> = apps.iter().flat_map(|app| entry(app)).collect();
            let count = u32::try_from(apps.len()).unwrap().to_le_bytes();
            [&[0; 20][..], &count, &entries].concat()
        };
        let read = |apps: &[&str]| Spending::decode(&mut oleaph_codec::Reader::new(&listed(apps)));
        assert!(read(&["cart", "shop"]).is_ok());
        assert_eq!(read(&["shop", "cart"]).err(), Some(DecodeError::Invalid));
        assert_eq!(read(&["shop", "shop"]).err(), Some(DecodeError::Invalid));
        assert_eq!(read(&["Shop"]).err(), Some(DecodeError::Invalid));
    }
}
