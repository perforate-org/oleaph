//! The keys of a database as one command sees them.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::ops::Bound;

use oleaph_client::{Error, Known, Page, Place, Shards, Slice, Sliced, Slicing};
use oleaph_storage::group::{self, Slot};
use oleaph_storage::{Answer, Deadline, End, Holding, KvOp, Lifetime, Op, Script, Span, Unread};

use super::Left;
use crate::reached::Reached;

/// The bytes of a grouped key before its name.
const SLOTTED: usize = 3;

/// The most keys read at once that a command did not ask for together.
const MOST_READ: usize = 256;

/// The most keys one call reads for a command that asked for more.
const PAGE: u64 = 1024;

/// The most keys of a turn that the shard is told of to count with them.
const MOST_KNOWN: usize = 1024;

/// Where the keys of a database lie on the shard.
///
/// The commands know the Redis key `k` by the keys of the group `k`. They lie
/// under the group `<database>k`, whose hash tag keeps all in the daemon's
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

    /// The key that `write`, made `now`, changes, where it lies, and what it
    /// leaves there.
    pub(super) fn write(&self, write: &KvOp, now: Deadline) -> Result<(Vec<u8>, Left), Error> {
        match write {
            KvOp::Put { key, value, ends } => Ok((
                self.inside(key),
                Some((value.clone(), ends.counted_from(now))),
            )),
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

/// How many keys of a range hold a value, and those asked for.
type Counted = (u64, Vec<Vec<u8>>);

/// What is known of the keys of a range that hold a value.
#[derive(Debug)]
struct Window {
    count: u64,
    /// Some of them, by their places.
    keys: BTreeMap<u64, Vec<u8>>,
}

/// What the shard holds with what the turn knows over it.
///
/// It keeps what it read, so a command reads each key once.
#[derive(Debug)]
pub(super) struct View<'a, S> {
    reached: &'a Reached<S>,
    placed: &'a Placed,
    over: Over<'a>,
    read: BTreeMap<Vec<u8>, Left>,
    /// The ranges it read whole, with the keys that hold a value.
    whole: BTreeMap<Between, Vec<Vec<u8>>>,
    /// What it knows of the ranges it read in part.
    windows: BTreeMap<Between, Window>,
    /// What ends until then has to be kept for the next run of the turn, if
    /// one is open.
    soon: Option<Deadline>,
    failure: Option<Error>,
}

impl<'a, S: Shards + Send + 'static> View<'a, S> {
    pub(super) const fn new(
        reached: &'a Reached<S>,
        placed: &'a Placed,
        over: Over<'a>,
        soon: Option<Deadline>,
    ) -> Self {
        Self {
            reached,
            placed,
            over,
            read: BTreeMap::new(),
            whole: BTreeMap::new(),
            windows: BTreeMap::new(),
            soon,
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

    /// The keys of the shard in `range` that hold a value, in order, all
    /// read.
    fn keys_inside(&mut self, range: &Between) -> Result<Vec<Vec<u8>>, Error> {
        if let Some(keys) = self.whole.get(range) {
            return Ok(keys.clone());
        }
        let (start, end) = range.clone();
        let mut keys = BTreeSet::new();
        let mut from = start.clone();
        // The first page tells how many are left.
        let mut pages = u64::MAX;
        while let Some(rest) = pages.checked_sub(1) {
            let Some(span) = Span::new(from, End::Before(end.clone())) else {
                break;
            };
            let slicing = Slicing::new(Place::Ahead(0), PAGE);
            let slice = self.reached.slice(span, slicing)?;
            pages = rest.min(slice.count().div_ceil(PAGE).saturating_sub(1));
            let found = self.take_in(slice);
            from = found.last().map(|last| past(last)).unwrap_or_default();
            keys.extend(found);
        }
        for (key, left) in self.changed(&start, &End::Before(end)) {
            let _changed = match left {
                Some(_) => keys.insert(key.clone()),
                None => keys.remove(key),
            };
        }
        let keys: Vec<_> = keys.into_iter().collect();
        let _new = self.whole.insert(range.clone(), keys.clone());
        Ok(keys)
    }

    /// Keeps what `slice` told: its keys, in order.
    fn take_in(&mut self, slice: Slice) -> Vec<Vec<u8>> {
        let mut keys = Vec::new();
        for sliced in slice.into_keys() {
            match sliced {
                Sliced::Stored {
                    key,
                    value,
                    lifetime,
                } => {
                    let left = Some((value, lifetime));
                    let _first = self.read.entry(key.clone()).or_insert(left);
                    keys.push(key);
                }
                Sliced::Known(key) => keys.push(key),
                _ => {}
            }
        }
        keys
    }

    /// The `take` keys from the one at `first` on in `range`, and how many
    /// there are in all: counted by the shard, or `None` if it cannot count
    /// what the turn sees.
    fn slice(
        &mut self,
        (start, end): &Between,
        first: Place,
        take: u64,
    ) -> Result<Option<Counted>, Error> {
        let known: BTreeMap<_, _> = self
            .changed(start, &End::Before(end.clone()))
            .map(|(key, left)| {
                let known = left.as_ref().map_or(Known::Gone, |_| Known::Held);
                (key.clone(), known)
            })
            .collect();
        if known.len() > MOST_KNOWN || self.ends_soon(start) {
            return Ok(None);
        }
        let Some(span) = Span::new(start.clone(), End::Before(end.clone())) else {
            return Ok(Some((0, Vec::new())));
        };
        let slicing = Slicing::new(first, take).knowing(known);
        let slice = self.reached.slice(span, slicing)?;
        Ok(Some((slice.count(), self.take_in(slice))))
    }

    /// Whether the group that `inside` lies in may be gone when the turn runs
    /// again. Then the shard counts other keys than now, so the turn has to
    /// keep all of them.
    ///
    /// The members of a group live as long as its head, which each command
    /// reads before it counts them.
    fn ends_soon(&self, inside: &[u8]) -> bool {
        let Some(soon) = self.soon else { return false };
        let Some((name, _)) = group::split(inside) else {
            return true;
        };
        let start = group::key(&name, b"");
        let end = End::past_prefix(&start);
        let range = (Bound::Included(start.as_slice()), end.bound());
        let read = self.read.range::<[u8], _>(range);
        let mut known = read.chain(self.changed(&start, &end));
        known.any(|(_, left)| {
            let deadline = left.as_ref().and_then(|(_, lifetime)| lifetime.deadline());
            deadline.is_some_and(|deadline| deadline <= soon)
        })
    }

    /// How many keys of the shard in `range` hold a value.
    fn count_inside(&mut self, range: &Between) -> Result<u64, Error> {
        if let Some(window) = self.windows.get(range) {
            return Ok(window.count);
        }
        // Whoever asks for the last key counts them first.
        let Some((count, last)) = self.slice(range, Place::Behind(0), 1)? else {
            let count = self.keys_inside(range)?.len();
            return Ok(u64::try_from(count).unwrap_or(u64::MAX));
        };
        let keys = count.checked_sub(1).into_iter().zip(last).collect();
        let _new = self.windows.insert(range.clone(), Window { count, keys });
        Ok(count)
    }

    /// The key at `index` among those of the shard in `range` that hold a
    /// value.
    fn nth_inside(&mut self, range: &Between, index: u64) -> Result<Option<Vec<u8>>, Error> {
        let window = self.windows.get(range);
        if let Some(window) = window
            && (index >= window.count || window.keys.contains_key(&index))
        {
            return Ok(window.keys.get(&index).cloned());
        }
        // Whoever reads one after the other gets more and more at once.
        let has = window.map_or(0, |window| window.keys.len());
        let take = u64::try_from(has.clamp(1, MOST_READ)).unwrap_or(1);
        let falls = index
            .checked_add(1)
            .is_some_and(|next| window.is_some_and(|window| window.keys.contains_key(&next)));
        let first = if falls {
            index.saturating_add(1).saturating_sub(take)
        } else {
            index
        };
        let Some((count, keys)) = self.slice(range, Place::Ahead(first), take)? else {
            let index = usize::try_from(index).unwrap_or(usize::MAX);
            return Ok(self.keys_inside(range)?.get(index).cloned());
        };
        let widened = self.windows.entry(range.clone()).or_insert(Window {
            count,
            keys: BTreeMap::new(),
        });
        widened.keys.extend((first..).zip(keys));
        Ok(widened.keys.get(&index).cloned())
    }

    /// The `take` keys after the first `skip` of the shard in `range` that
    /// hold a value.
    fn some_inside(
        &mut self,
        range: &Between,
        skip: u64,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, Error> {
        let wanted = skip..skip.saturating_add(take);
        if let Some(window) = self.windows.get(range) {
            // What is past the last key is known not to be there.
            let end = wanted.end.min(window.count);
            let some = wanted.start.min(end)..end;
            let known: Vec<_> = window.keys.range(some.clone()).collect();
            if u64::try_from(known.len()) == Ok(some.end.saturating_sub(some.start)) {
                return Ok(known.into_iter().map(|(_, key)| key.clone()).collect());
            }
        }
        let mut found = Vec::new();
        let (mut first, mut end) = (wanted.start, wanted.end);
        while let Some(left) = NonZeroU64::new(end.saturating_sub(first)) {
            let page = left.get().min(PAGE);
            let Some((count, keys)) = self.slice(range, Place::Ahead(first), page)? else {
                let skip = usize::try_from(skip).unwrap_or(usize::MAX);
                let take = usize::try_from(take).unwrap_or(usize::MAX);
                let keys = self.keys_inside(range)?;
                return Ok(keys.into_iter().skip(skip).take(take).collect());
            };
            // Whoever asks again, as for the end of a list with each member
            // it pushes, reads them once.
            let window = self.windows.entry(range.clone()).or_insert(Window {
                count,
                keys: BTreeMap::new(),
            });
            window.keys.extend((first..).zip(keys.iter().cloned()));
            found.extend(keys);
            end = end.min(count);
            first = first.saturating_add(page);
        }
        Ok(found)
    }

    /// Where the keys of the commands from `start` to `end` lie on the shard,
    /// and a key in the slot they are in.
    fn between<'key>(
        &self,
        start: Bound<&'key [u8]>,
        end: Bound<&[u8]>,
    ) -> Result<(&'key [u8], Between), Unread> {
        let after = |key: &[u8]| past(&self.placed.inside(key));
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
        Ok((like, (from, to)))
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
        let (like, range) = self.between(start, end)?;
        let keys = self.keys_inside(&range);
        let keys = self.told(keys)?;
        let outside = keys.iter().filter_map(|key| self.placed.outside(like, key));
        Ok(outside.collect())
    }

    fn nth_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        index: u64,
    ) -> Result<Option<Vec<u8>>, Unread> {
        let (like, range) = self.between(start, end)?;
        let key = self.nth_inside(&range, index);
        let key = self.told(key)?;
        Ok(key.and_then(|key| self.placed.outside(like, &key)))
    }

    fn count_between(&mut self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> Result<u64, Unread> {
        let (_, range) = self.between(start, end)?;
        let count = self.count_inside(&range);
        self.told(count)
    }

    fn some_between(
        &mut self,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
        skip: u64,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, Unread> {
        let (like, range) = self.between(start, end)?;
        let keys = self.some_inside(&range, skip, take);
        let keys = self.told(keys)?;
        let outside = keys.iter().filter_map(|key| self.placed.outside(like, key));
        Ok(outside.collect())
    }
}

/// The first key after `key`.
fn past(key: &[u8]) -> Vec<u8> {
    [key, &[0]].concat()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Bound::{Excluded, Included, Unbounded};
    use std::sync::Arc;

    use oleaph_client::{Call, Reply, Shards};
    use oleaph_meta::Assurance;
    use oleaph_shard::{Shard, ShardId, SpaceId};
    use oleaph_storage::{
        Command, Deadline, Holding as _, KvState, Lifetime, Retention, TxnId, Unread, Version,
        WriteBatch, group,
    };

    use super::{Placed, View};
    use crate::reached::Reached;

    /// A shard that tells of the keys of its state, a stretch at a time.
    #[derive(Debug)]
    struct Told(KvState);

    impl Shards for Told {
        fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
            Some(ShardId::FIRST)
        }

        fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
            Some(Assurance::Cft)
        }

        async fn refresh(&self) -> Vec<Shard> {
            vec![Shard::whole(SpaceId::DEFAULT, ShardId::FIRST)]
        }

        async fn call(&self, _shard: ShardId, call: Call) -> Option<Reply> {
            let Call::LatestSlice(span, slicing) = call else {
                return None;
            };
            let mut latest = self.0.latest_by(self.now());
            slicing.read(&span, &mut latest).ok().map(Reply::Slice)
        }

        fn now(&self) -> Deadline {
            Deadline::from_millis(1)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    #[test]
    fn the_keys_between_two_are_those_of_the_shard_with_what_the_turn_wrote() {
        let placed = Placed::new(b"{bot}:kv:".to_vec());
        let key = |part: &[u8]| group::key(b"set", part);
        let held = [b"a", b"b", b"c", b"e"].map(|part| placed.inside(&key(part)));
        let batch = held
            .into_iter()
            .fold(WriteBatch::new(), |batch, at| batch.put(at, b"v".to_vec()));
        let mut state = KvState::new(Retention::DEFAULT);
        let applied = state.apply_at(
            Version::new(1),
            Deadline::from_millis(1),
            Command::Kv(batch),
        );
        assert!(applied.is_ok(), "{applied:?}");

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let shards = Arc::new(Told(state));
        let reached = Reached::new(shards, SpaceId::DEFAULT, runtime.handle().clone());
        let seen = BTreeMap::new();
        let draft = BTreeMap::from([
            (placed.inside(&key(b"b")), None),
            (
                placed.inside(&key(b"d")),
                Some((b"v".to_vec(), Lifetime::Lasting)),
            ),
        ]);
        let mut view = View::new(&reached, &placed, [&seen, &draft], None);
        let (first, last) = (key(b"a"), key(b"e"));
        // The last is known once they are counted, the others are not.
        let between = (Included(first.as_slice()), Included(last.as_slice()));
        assert_eq!(view.count_between(between.0, between.1), Ok(4));
        for (index, part) in [(3, b"e"), (0, b"a"), (2, b"d"), (1, b"c")] {
            let nth = view.nth_between(between.0, between.1, index);
            assert_eq!(nth, Ok(Some(key(part))), "at {index}");
        }
        assert_eq!(view.nth_between(between.0, between.1, 4), Ok(None));
        assert_eq!(
            view.keys_between(Included(&first), Excluded(&last)),
            Ok([b"a", b"c", b"d"].map(|part| key(part)).to_vec())
        );
        assert_eq!(
            view.keys_between(Excluded(&first), Included(&last)),
            Ok([b"c", b"d", b"e"].map(|part| key(part)).to_vec())
        );
        let all = view.keys_between(Included(&first), Unbounded);
        assert_eq!(all, Err(Unread::Undeclared), "more than one group");
    }

    #[test]
    fn keys_move_into_the_daemons_slot_and_back() {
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
