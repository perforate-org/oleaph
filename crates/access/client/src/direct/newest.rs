//! Reads of the newest values that keys hold, within what the caller has room
//! for.

use std::collections::BTreeMap;

use oleaph_meta::Assurance;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{Abort, Failure, KeyValue, Limit, Order, Quota, Span, Version, Window};

use super::{Direct, misrouted};
use crate::remote::{Call, MOST_LATEST, Reply};
use crate::shards::pauses::pauses;
use crate::shards::{Error, Shards};

/// How many times as much a range is said to hold when it holds more than
/// was asked for.
const MORE: u64 = 4;

/// Reads of the newest values, as [`Direct`] says.
#[derive(Debug)]
pub(super) struct Newest<'shards, S>(Direct<'shards, S>);

impl<S> Clone for Newest<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Newest<'_, S> {}

impl<'shards, S: Shards> Newest<'shards, S> {
    /// Those that `direct` makes, within its quota.
    pub(super) const fn of(direct: Direct<'shards, S>) -> Self {
        Self(direct)
    }

    /// [`Direct::get_all`].
    pub(super) async fn get_all(
        self,
        space: SpaceId,
        keys: &[Vec<u8>],
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        match self.0.shards.assurance(space) {
            Some(Assurance::Cft) => self.latest(space, keys).await,
            Some(Assurance::Bft | _) => self.versioned(space, keys).await,
            None => Err(Error::Unmapped(space)),
        }
    }

    /// [`Direct::get_all`] on a crash fault tolerant space: a
    /// [`Call::Latest`] to each shard the keys lie on, again for the keys
    /// of a shard that split meanwhile.
    pub(super) async fn latest(
        self,
        space: SpaceId,
        keys: &[Vec<u8>],
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let mut read = Found::none(keys.len(), self.0.quota);
        let mut pauses = pauses();
        loop {
            let mut error = None;
            for (shard, places) in self.unread(space, keys, &read.slots)? {
                error = self
                    .latest_on(shard, keys, &places, &mut read)
                    .await?
                    .or(error);
            }
            let Some(error) = error else {
                return read.values();
            };
            let Some(pause) = pauses.next() else {
                return Err(error);
            };
            self.0.shards.pause(pause).await;
        }
    }

    /// The places of the `keys` of `space` not `read` yet, by the
    /// shard that holds them, at most [`MOST_LATEST`] to a call.
    fn unread(
        self,
        space: SpaceId,
        keys: &[Vec<u8>],
        read: &[Slot],
    ) -> Result<Vec<(ShardId, Vec<usize>)>, Error> {
        let mut shards: BTreeMap<ShardId, Vec<usize>> = BTreeMap::new();
        let unread = keys
            .iter()
            .zip(read)
            .enumerate()
            .filter(|(_, (_, slot))| **slot == Slot::Unread);
        for (at, (key, _)) in unread {
            shards
                .entry(self.0.locate(space, key)?)
                .or_default()
                .push(at);
        }
        let mut calls = Vec::new();
        for (shard, places) in shards {
            calls.extend(
                places
                    .chunks(MOST_LATEST)
                    .map(|call| (shard, call.to_vec())),
            );
        }
        Ok(calls)
    }

    /// Reads the `keys` at `places` on `shard` into `read`: `Some` error
    /// when the shard no longer holds them all, and they are to be read
    /// again.
    async fn latest_on(
        self,
        shard: ShardId,
        keys: &[Vec<u8>],
        places: &[usize],
        read: &mut Found,
    ) -> Result<Option<Error>, Error> {
        let asked = places.iter().filter_map(|at| keys.get(*at).cloned());
        let call = Call::Latest(asked.collect(), read.left());
        let reply = self.0.call(shard, call).await?;
        if let Reply::Refused(Abort::Failed(Failure::TooMuch(bytes))) = reply {
            read.pass(places, bytes);
            return Ok(None);
        }
        let Reply::Values(_, values) = reply else {
            return misrouted(Error::of(reply)).map(Some);
        };
        if values.len() != places.len() {
            return Err(Error::Failed("a value for each key".to_owned()));
        }
        read.put(places, values);
        Ok(None)
    }

    /// [`Direct::get_all`] on a Byzantine fault tolerant space: each
    /// shard's keys read at the version its leader names first.
    pub(super) async fn versioned(
        self,
        space: SpaceId,
        keys: &[Vec<u8>],
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let mut versions: BTreeMap<ShardId, (Shard, Version)> = BTreeMap::new();
        let mut values = self.0.quota.gather();
        let shards = keys
            .iter()
            .map(|key| self.0.locate(space, key))
            .collect::<Result<Vec<_>, _>>()?;
        for (key, shard) in keys.iter().zip(&shards) {
            let shard = *shard;
            let alone = shards.iter().filter(|other| **other == shard).count() == 1;
            if alone && let Some([value]) = self.newest(shard, key).await {
                values.add(value.as_ref().map_or(0, Vec::len), || value);
                continue;
            }
            let value = if let Some((held, at)) = versions.get(&shard) {
                self.0.value(held, *at, key).await?
            } else {
                let there = keys.iter().zip(&shards).filter(|(_, on)| **on == shard);
                let there = there.map(|(wanted, _)| wanted.as_slice());
                let (held, at) = self.0.begin_on(shard, there).await?;
                let value = self.0.value(&held, at, key).await?;
                let _earlier = versions.insert(held.id(), (held, at));
                value
            };
            values.add(value.as_ref().map_or(0, Vec::len), || value);
        }
        values.all().map_err(unfit)
    }

    /// The newest value of `key` on the Byzantine fault tolerant shard
    /// `shard`, in one round: one member proves it, as its committee
    /// certified it lately, or enough members agree on it. `None` when
    /// neither came, and the key is to be read at a version begun first.
    pub(super) async fn newest(self, shard: ShardId, key: &[u8]) -> Option<[Option<Vec<u8>>; 1]> {
        let reply = self
            .0
            .call(shard, Call::Latest(vec![key.to_vec()], Quota::MOST))
            .await;
        let Ok(Reply::Values(_, read)) = reply else {
            return None;
        };
        <[Option<Vec<u8>>; 1]>::try_from(read).ok()
    }
}

/// What `span` asks for, as far as `quota` goes: a little more would
/// tell that there is more.
pub(super) const fn whole(quota: Quota, span: Span) -> Window {
    let bytes = quota.bytes().saturating_add(1);
    Window::new(span, Order::Ascending, Limit::bytes(bytes))
}

/// `entries`, which [`whole`] asked for, if they are all there
/// are.
///
/// # Errors
///
/// [`Failure::TooMuch`] when they are not. Nobody counted the rest, so it
/// tells of [`MORE`] times the quota.
pub(super) fn fitting(quota: Quota, entries: Vec<KeyValue>) -> Result<Vec<KeyValue>, Error> {
    let bytes = entries.iter().fold(0_u64, |bytes, (key, value)| {
        bytes.saturating_add(Quota::weigh(key.len().saturating_add(value.len())))
    });
    if bytes <= quota.bytes() {
        return Ok(entries);
    }
    let more = quota.bytes().saturating_mul(MORE);
    Err(unfit(Failure::TooMuch(bytes.max(more))))
}

/// Where a key of [`Direct::get_all`] stands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Slot {
    /// It is to be read.
    Unread,
    /// It read this value.
    Read(Option<Vec<u8>>),
}

impl Slot {
    /// The value it read, if it is there.
    fn value(self) -> Option<Vec<u8>> {
        match self {
            Self::Unread => None,
            Self::Read(value) => value,
        }
    }
}

/// What [`Direct::get_all`] read so far: once that comes to more than the
/// quota, only how much there is.
struct Found {
    slots: Vec<Slot>,
    quota: Quota,
    bytes: u64,
}

impl Found {
    /// Nothing yet of `count` keys.
    fn none(count: usize, quota: Quota) -> Self {
        Self {
            slots: vec![Slot::Unread; count],
            quota,
            bytes: 0,
        }
    }

    /// How much more fits.
    const fn left(&self) -> Quota {
        Quota::of(self.quota.bytes().saturating_sub(self.bytes))
    }

    /// The keys at `places` hold `values`.
    fn put(&mut self, places: &[usize], values: Vec<Option<Vec<u8>>>) {
        for (at, value) in places.iter().zip(values) {
            let bytes = Quota::weigh(value.as_ref().map_or(0, Vec::len));
            self.bytes = self.bytes.saturating_add(bytes);
            if let Some(slot) = self.slots.get_mut(*at) {
                *slot = Slot::Read(value);
            }
        }
    }

    /// The keys at `places` hold `bytes`, more than fits: they are not read,
    /// and what was is let go.
    fn pass(&mut self, places: &[usize], bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
        for at in places {
            if let Some(slot) = self.slots.get_mut(*at) {
                *slot = Slot::Read(None);
            }
        }
        for slot in &mut self.slots {
            if let Slot::Read(value) = slot {
                *value = None;
            }
        }
    }

    /// The values, if they fit.
    fn values(self) -> Result<Vec<Option<Vec<u8>>>, Error> {
        if self.bytes > self.quota.bytes() {
            return Err(unfit(Failure::TooMuch(self.bytes)));
        }
        Ok(self.slots.into_iter().map(Slot::value).collect())
    }
}

/// That what was read does not fit, as a shard says it.
pub(super) const fn unfit(failure: Failure) -> Error {
    Error::Refused(Abort::Failed(failure))
}
