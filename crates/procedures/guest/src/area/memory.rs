//! The database in memory that takes the host's place in tests: what the
//! interfaces `keys`, `shared`, `formats`, `clock` and `words` answer.

pub(crate) mod words;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_data::Value as _;

use crate::__bindings::oleaph::db::keys::Refusal;

thread_local! {
    /// The database that the call this thread runs reaches.
    static OPEN: RefCell<Option<Held>> = const { RefCell::new(None) };
}

/// Whether the call that runs may write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Access {
    Read,
    #[default]
    Write,
}

/// What a database holds: the app's area, and the keys outside it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Held {
    own: Area,
    shared: Area,
    now: u64,
    /// How much later than `now` the clock says it is.
    ahead: u64,
    access: Access,
    /// The format that the app is to write, if an older one than its newest.
    writing: Option<u32>,
}

impl Held {
    /// What `run` answers when this is the database it reaches, and what
    /// that then holds.
    pub(crate) fn run<T>(self, run: impl FnOnce() -> T) -> (T, Self) {
        let before = OPEN.replace(Some(self));
        let ran = run();
        (ran, OPEN.replace(before).unwrap_or_default())
    }

    /// The same, which refuses every write.
    pub(crate) fn read_only(self) -> Self {
        Self {
            access: Access::Read,
            ..self
        }
    }

    /// The database that the call which runs reaches, to be read alone, whose
    /// clock is `ahead` of what the call is told.
    pub(crate) fn reached(ahead: u64) -> Self {
        let held = OPEN.with_borrow(Option::clone).unwrap_or_default();
        let ahead = after(held.ahead, ahead);
        Self { ahead, ..held }.read_only()
    }

    /// Has `length` pass.
    pub(crate) fn advance(&mut self, length: Duration) {
        let length = u64::try_from(length.as_millis()).unwrap_or(u64::MAX);
        self.now = after(self.now, length);
    }

    /// Has the app write the format `writing`, as while a version of it runs
    /// that knows none after that.
    #[cfg(test)]
    pub(crate) const fn write_in(&mut self, writing: Option<u32>) {
        self.writing = writing;
    }

    /// Itself, to write to.
    const fn written(&mut self) -> Answered<&mut Self> {
        match self.access {
            Access::Read => Err(Refusal::ReadOnly),
            Access::Write => Ok(self),
        }
    }
}

/// The moment `length` after `moment`, in milliseconds.
const fn after(moment: u64, length: u64) -> u64 {
    moment.saturating_add(length)
}

type Answered<T> = Result<T, Refusal>;
type Entry = (Vec<u8>, Vec<u8>);

/// Keys, and what each holds.
#[derive(Debug, Clone, Default)]
struct Area(BTreeMap<Vec<u8>, Kept>);

/// A value, and the moment it ends at, if it does.
#[derive(Debug, Clone)]
struct Kept {
    value: Vec<u8>,
    ends: Option<u64>,
}

impl Kept {
    fn lives_at(&self, now: u64) -> bool {
        self.ends.is_none_or(|ends| ends > now)
    }
}

impl Area {
    fn get(&self, key: &[u8], now: u64) -> Option<&Kept> {
        self.0.get(key).filter(|kept| kept.lives_at(now))
    }

    fn put(&mut self, key: &[u8], kept: Kept, now: u64) -> Option<Vec<u8>> {
        lived(self.0.insert(key.to_vec(), kept), now)
    }

    fn take(&mut self, key: &[u8], now: u64) -> Option<Vec<u8>> {
        lived(self.0.remove(key), now)
    }

    fn add(&mut self, key: &[u8], by: i64, now: u64) -> Answered<i64> {
        let (held, ends) = match self.get(key, now) {
            None => (0, None),
            Some(kept) => (
                i64::from_bytes(kept.value.clone()).map_err(|_| Refusal::NotAnInteger)?,
                kept.ends,
            ),
        };
        let sum = held.checked_add(by).ok_or(Refusal::Overflow)?;
        let value = sum.to_bytes();
        let _held = self.put(key, Kept { value, ends }, now);
        Ok(sum)
    }

    /// The entries from `start` to before `end`, in key order.
    fn entries(
        &self,
        start: &[u8],
        end: Option<&[u8]>,
        now: u64,
    ) -> impl DoubleEndedIterator<Item = Entry> {
        self.0
            .iter()
            .filter(move |(key, kept)| {
                key.as_slice() >= start
                    && end.is_none_or(|end| key.as_slice() < end)
                    && kept.lives_at(now)
            })
            .map(|(key, kept)| (key.clone(), kept.value.clone()))
    }
}

/// What `kept` held at `now`.
fn lived(kept: Option<Kept>, now: u64) -> Option<Vec<u8>> {
    kept.filter(|kept| kept.lives_at(now))
        .map(|kept| kept.value)
}

/// What `ask` answers of the open database. Outside a [`TestDb`]'s call
/// there is none, and none of its keys is declared.
fn asked<T>(ask: impl FnOnce(&mut Held) -> Answered<T>) -> Answered<T> {
    OPEN.with_borrow_mut(|open| open.as_mut().map_or(Err(Refusal::Undeclared), ask))
}

/// `limit`, as a count of entries.
fn count(limit: u32) -> usize {
    usize::try_from(limit).unwrap_or(usize::MAX)
}

/// The entries `packed` holds: each key and value after its length.
fn unpacked(mut packed: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut part = move || {
        let (len, rest) = packed.split_first_chunk()?;
        let len = usize::try_from(u32::from_le_bytes(*len)).ok()?;
        let (part, rest) = rest.split_at_checked(len)?;
        packed = rest;
        Some(part)
    };
    std::iter::from_fn(move || part().zip(part()))
}

/// The functions of the host for the keys in `$area`, as `wit-bindgen`
/// gives them.
macro_rules! host {
    ($(#[$doc:meta])* $name:ident, $area:ident) => {
        $(#[$doc])*
        pub(crate) mod $name {
            use super::{Answered, Entry, Kept, after, asked, count, unpacked};

            pub(crate) fn get(key: &[u8]) -> Answered<Option<Vec<u8>>> {
                asked(|held| Ok(held.$area.get(key, held.now).map(|kept| kept.value.clone())))
            }

            pub(crate) fn put(key: &[u8], value: &[u8]) -> Answered<Option<Vec<u8>>> {
                kept(key, value, |_| None)
            }

            pub(crate) fn put_expiring(
                key: &[u8],
                value: &[u8],
                expires_in: u64,
            ) -> Answered<Option<Vec<u8>>> {
                kept(key, value, |now| Some(after(now, expires_in)))
            }

            fn kept(
                key: &[u8],
                value: &[u8],
                ends: impl FnOnce(u64) -> Option<u64>,
            ) -> Answered<Option<Vec<u8>>> {
                asked(|held| {
                    let held = held.written()?;
                    let kept = Kept {
                        value: value.to_vec(),
                        ends: ends(held.now),
                    };
                    Ok(held.$area.put(key, kept, held.now))
                })
            }

            pub(crate) fn put_packed(entries: &[u8], expires_in: Option<u64>) -> Answered<()> {
                for (key, value) in unpacked(entries) {
                    let _held = kept(key, value, |now| Some(after(now, expires_in?)))?;
                }
                Ok(())
            }

            pub(crate) fn take(key: &[u8]) -> Answered<Option<Vec<u8>>> {
                asked(|held| {
                    let held = held.written()?;
                    Ok(held.$area.take(key, held.now))
                })
            }

            pub(crate) fn add(key: &[u8], by: u64) -> Answered<i64> {
                asked(|held| {
                    let held = held.written()?;
                    held.$area.add(key, by.cast_signed(), held.now)
                })
            }

            pub(crate) fn entries(
                start: &[u8],
                end: Option<&[u8]>,
                limit: u32,
            ) -> Answered<Vec<Entry>> {
                asked(|held| {
                    let entries = held.$area.entries(start, end, held.now);
                    Ok(entries.take(count(limit)).collect())
                })
            }

            pub(crate) fn entries_back(
                start: &[u8],
                end: Option<&[u8]>,
                limit: u32,
            ) -> Answered<Vec<Entry>> {
                asked(|held| {
                    let entries = held.$area.entries(start, end, held.now);
                    Ok(entries.rev().take(count(limit)).collect())
                })
            }

            pub(crate) fn remove_entries(
                start: &[u8],
                end: Option<&[u8]>,
                limit: u32,
            ) -> Answered<u32> {
                asked(|held| {
                    let held = held.written()?;
                    let entries = held.$area.entries(start, end, held.now);
                    let keys: Vec<_> = entries.take(count(limit)).collect();
                    let mut removed = 0_u32;
                    for (key, _) in keys {
                        let _held = held.$area.take(&key, held.now);
                        removed = removed.saturating_add(1);
                    }
                    Ok(removed)
                })
            }
        }
    };
}

host! {
    /// The keys of the app's area.
    keys, own
}
host! {
    /// The keys outside the app's area.
    shared, shared
}

/// The clock of the open database.
pub(crate) mod clock {
    use super::{OPEN, after};

    pub(crate) fn now() -> u64 {
        OPEN.with_borrow(|open| open.as_ref().map_or(0, |held| after(held.now, held.ahead)))
    }
}

/// The formats of the app's data: no other version of it runs, so it writes
/// the newest, unless a test says otherwise.
pub(crate) mod formats {
    use super::OPEN;

    pub(crate) fn writing() -> Option<u32> {
        OPEN.with_borrow(|open| open.as_ref().and_then(|held| held.writing))
    }
}
