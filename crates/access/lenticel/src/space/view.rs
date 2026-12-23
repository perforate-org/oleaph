//! The keys of a database as one command sees them.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use oleaph_client::{Error, Page, Shards};
use oleaph_storage::group::{self, Slot};
use oleaph_storage::{Answer, Deadline, End, Holding, KvOp, Lifetime, Op, Script, Span, Unread};

use super::Left;
use crate::reached::Reached;

/// The bytes of a grouped key before its name.
const SLOTTED: usize = 3;

/// The most keys read at once.
const MOST_READ: usize = 256;

/// Where the keys of a database lie on the shard.
///
/// The commands know the Redis key `k` by the keys of the group `k`. They lie
/// under the group `<database>k`, whose hash tag keeps all in the worker's
/// slot. The name is written the same way in both, so the keys of one group
/// keep their order.
#[derive(Debug, Clone)]
pub(super) struct Placed {
    /// What the names on the shard start with.
    database: Vec<u8>,
    /// What the keys on the shard start with.
    start: Vec<u8>,
}

impl Placed {
    /// Under names that start with `database`, which has no zero byte.
    pub(super) fn new(database: Vec<u8>) -> Self {
        let start = [Slot::of(&database).start().as_slice(), &database].concat();
        Self { database, start }
    }

    /// Where `key`, or a bound between keys of its group, lies.
    pub(super) fn inside(&self, key: &[u8]) -> Vec<u8> {
        let named = key.get(SLOTTED..).unwrap_or_default();
        [self.start.as_slice(), named].concat()
    }

    /// The key `write` changes, where it lies, and what it leaves there.
    pub(super) fn write(&self, write: &KvOp) -> Result<(Vec<u8>, Left), Error> {
        match write {
            KvOp::Put {
                key,
                value,
                lifetime,
            } => Ok((self.inside(key), Some((value.clone(), *lifetime)))),
            KvOp::Delete { key } => Ok((self.inside(key), None)),
            other => Err(Error::Failed(format!("unexpected: {other:?}"))),
        }
    }

    /// The key of the commands that lies at `key`, in the slot that `like`
    /// is in.
    fn outside(&self, like: &[u8], key: &[u8]) -> Option<Vec<u8>> {
        let named = key.strip_prefix(self.start.as_slice())?;
        Some([like.get(..SLOTTED)?, named].concat())
    }

    /// The key of the commands that lies at `key`, if it is of a group.
    fn grouped(&self, key: &[u8]) -> Option<Vec<u8>> {
        let (name, rest) = group::split(key)?;
        let name = name.strip_prefix(self.database.as_slice())?;
        Some(group::key(name, rest))
    }
}

/// From the first key to before the second.
type Between = (Vec<u8>, Vec<u8>);

/// What the turn knows over what the shard holds: what it read, and over that
/// what it wrote.
type Over<'a> = [&'a BTreeMap<Vec<u8>, Left>; 2];

/// What the shard holds with what the turn knows over it.
///
/// It keeps what it read, so a command reads each key once.
#[derive(Debug)]
pub(super) struct View<'a, S> {
    reached: &'a Reached<S>,
    placed: &'a Placed,
    over: Over<'a>,
    read: BTreeMap<Vec<u8>, Left>,
    /// The ranges it read, with the keys that hold a value.
    ranges: BTreeMap<Between, Vec<Vec<u8>>>,
    failure: Option<Error>,
}

impl<'a, S: Shards + Send + 'static> View<'a, S> {
    pub(super) const fn new(reached: &'a Reached<S>, placed: &'a Placed, over: Over<'a>) -> Self {
        Self {
            reached,
            placed,
            over,
            read: BTreeMap::new(),
            ranges: BTreeMap::new(),
            failure: None,
        }
    }

    /// What it read of the shard, or why a read failed.
    pub(super) fn into_read(self) -> Result<BTreeMap<Vec<u8>, Left>, Error> {
        self.failure.map_or(Ok(self.read), Err)
    }

    /// What the turn knows that `key` holds.
    fn known(&self, key: &[u8]) -> Option<&'a Left> {
        self.over.iter().rev().find_map(|over| over.get(key))
    }

    /// Reads `keys` of the commands ahead.
    pub(super) fn fetch(&mut self, keys: &[&[u8]]) -> Result<(), Error> {
        let keys = keys.iter().map(|key| self.placed.inside(key));
        self.fetch_inside(keys.collect())
    }

    /// Reads the keys of the shard `wanted` that are neither read nor known.
    fn fetch_inside(&mut self, mut wanted: Vec<Vec<u8>>) -> Result<(), Error> {
        wanted.retain(|key| self.known(key).is_none() && !self.read.contains_key(key));
        for keys in wanted.chunks(MOST_READ) {
            let script = keys.iter().fold(Script::new(), |script, key| {
                let (key, again) = (key.clone(), key.clone());
                script
                    .then(Op::Get { key })
                    .then(Op::Lifetime { key: again })
            });
            let answers = self.reached.run(script)?;
            for (key, answered) in keys.iter().zip(answers.chunks(2)) {
                let _before = self.read.insert(key.clone(), left(answered)?);
            }
        }
        Ok(())
    }

    /// The keys of the shard in `range` that hold a value, in order.
    fn keys_inside(&mut self, range: Between) -> Result<Vec<Vec<u8>>, Error> {
        if let Some(keys) = self.ranges.get(&range) {
            return Ok(keys.clone());
        }
        let (start, end) = range.clone();
        let Some(span) = Span::new(start, End::Before(end)) else {
            return Ok(Vec::new());
        };
        let entries = self.reached.range(span.clone())?;
        let mut keys: BTreeSet<_> = entries.into_iter().map(|(key, _)| key).collect();
        // Most commands that list keys read them next.
        self.fetch_inside(keys.iter().cloned().collect())?;
        for (key, left) in self.changed(span.start(), span.end()) {
            let _changed = match left {
                Some(_) => keys.insert(key.clone()),
                None => keys.remove(key),
            };
        }
        let keys: Vec<_> = keys.into_iter().collect();
        let _new = self.ranges.insert(range, keys.clone());
        Ok(keys)
    }

    /// The entries from `start` on, the first of all if it is empty, a page
    /// of them, and where the next page starts, in the order of the shard.
    ///
    /// What it lists is not kept for a turn that runs again.
    pub(super) fn page(&self, start: &[u8], now: Deadline) -> Result<Page, Error> {
        let start = if start.is_empty() {
            self.placed.start.clone()
        } else {
            start.to_vec()
        };
        let end = End::past_prefix(&self.placed.start);
        let past = |key: &[u8]| matches!(&end, End::Before(end) if key >= end.as_slice());
        let (entries, next) = self.reached.page(start.clone())?.into_parts();
        let next = next.filter(|next| !past(next));
        let mut entries: BTreeMap<_, _> =
            entries.into_iter().filter(|(key, _)| !past(key)).collect();
        let until = next.clone().map_or(end, End::Before);
        for (key, left) in self.changed(&start, &until) {
            let _before = match left {
                Some((value, lifetime)) if lifetime.lives_at(now) => {
                    entries.insert(key.clone(), value.clone())
                }
                Some(_) | None => entries.remove(key),
            };
        }
        let entries = entries.into_iter();
        let grouped = entries.filter_map(|(key, value)| Some((self.placed.grouped(&key)?, value)));
        Ok(Page::new(grouped.collect(), next))
    }

    /// What the turn knows from `start` to `end`, the latest of a key last.
    fn changed(&self, start: &[u8], end: &End) -> impl Iterator<Item = (&'a Vec<u8>, &'a Left)> {
        let range = (Bound::Included(start), end.bound());
        self.over
            .into_iter()
            .flat_map(move |over| over.range::<[u8], _>(range))
    }

    /// Keeps why a read failed.
    fn told<T>(&mut self, read: Result<T, Error>) -> Result<T, Unread> {
        read.map_err(|error| {
            self.failure = Some(error);
            Unread::Failed
        })
    }
}

/// What a key holds by the answers to a read of its value and its lifetime.
fn left(answers: &[Answer]) -> Result<Left, Error> {
    if let [Answer::Value(value), Answer::Lifetime { lifetime, .. }] = answers {
        Ok(value.clone().zip(*lifetime))
    } else {
        Err(Error::Failed(format!("unexpected: {answers:?}")))
    }
}

impl<S: Shards + Send + 'static> Holding for View<'_, S> {
    type Error = Unread;

    fn held(&mut self, key: &[u8]) -> Result<Option<(Vec<u8>, Lifetime)>, Unread> {
        let key = self.placed.inside(key);
        if let Some(left) = self.known(&key) {
            return Ok(left.clone());
        }
        let fetched = self.fetch_inside(vec![key.clone()]);
        self.told(fetched)?;
        Ok(self.read.get(&key).cloned().flatten())
    }

    fn keys_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<Vec<Vec<u8>>, Unread> {
        // The first key after `key`.
        let after = |key: &[u8]| [self.placed.inside(key).as_slice(), &[0]].concat();
        let (like, from) = match start {
            Bound::Included(key) => (key, self.placed.inside(key)),
            Bound::Excluded(key) => (key, after(key)),
            // The commands read no more than one group.
            Bound::Unbounded => return Err(Unread::Undeclared),
        };
        let to = match end {
            Bound::Included(key) => after(key),
            Bound::Excluded(key) => self.placed.inside(key),
            Bound::Unbounded => return Err(Unread::Undeclared),
        };
        let keys = self.keys_inside((from, to));
        let keys = self.told(keys)?;
        let outside = keys.iter().filter_map(|key| self.placed.outside(like, key));
        Ok(outside.collect())
    }
}

#[cfg(test)]
mod tests {
    use oleaph_storage::group;

    use super::Placed;

    #[test]
    fn keys_move_into_the_workers_slot_and_back() {
        let placed = Placed::new(b"{bot}:kv:".to_vec());
        for name in [&b"score"[..], b"{other}x", b"a\0b", b""] {
            let key = group::key(name, b"hfield");
            let inside = placed.inside(&key);
            let named = [b"{bot}:kv:", name].concat();
            assert_eq!(inside, group::key(&named, b"hfield"), "{name:?}");
            assert_eq!(placed.outside(&key, &inside), Some(key.clone()), "{name:?}");
            assert_eq!(placed.grouped(&inside), Some(key), "{name:?}");
        }
        let other = Placed::new(b"{bot}:kv1:".to_vec()).inside(&group::key(b"k", b"s"));
        assert_eq!(placed.outside(&other, &other), None, "another database");
        assert_eq!(placed.grouped(&other), None, "another database");
    }
}
