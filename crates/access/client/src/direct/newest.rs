//! Reads of the newest values that keys hold, within what the caller has room
//! for.

use std::collections::BTreeMap;

use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{
    Abort, Failure, KeyValue, Lifetime, Limit, Order, Parcel, Quota, Span, Stored, Window,
};

use super::outcome::misrouted;
use crate::across::glance::glance;
use crate::remote::{Call, MOST_LATEST, Reply};
use crate::shards::pauses::pauses;
use crate::shards::{Error, Shards};

/// How many times as much a range is said to hold when it holds more than
/// was asked for.
const MORE: u64 = 4;

/// A value, and how long it lives.
pub(super) type Lasting = (Vec<u8>, Lifetime);

/// The keys of one stretch of a space, as [`Direct::page`](super::Direct::page)
/// reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    entries: Vec<KeyValue>,
    next: Option<Vec<u8>>,
}

impl Page {
    /// The page `parcel` holds of what one shard holds of a span, whose
    /// `tail` other shards hold: a page with nothing when nothing is left
    /// on that shard, after which the tail starts.
    pub(super) fn of(tail: Option<&Span>, parcel: Option<Parcel>) -> Self {
        let Some(parcel) = parcel else {
            return Self::new(Vec::new(), tail.map(|tail| tail.start().to_vec()));
        };
        let entries: Vec<KeyValue> = parcel
            .entries()
            .map(|(key, stored)| (key.to_vec(), stored.value().to_vec()))
            .collect();
        // The smallest key after the parcel's last.
        let next = [parcel.last(), &[0]].concat();
        Self::new(entries, Some(next))
    }

    /// A page of `entries`, in key order, after which the next starts at
    /// `next`, or none does.
    #[must_use]
    pub const fn new(entries: Vec<KeyValue>, next: Option<Vec<u8>>) -> Self {
        Self { entries, next }
    }

    /// Its entries, in key order, and where the next page starts, or
    /// `None` past the last key.
    #[must_use]
    pub fn into_parts(self) -> (Vec<KeyValue>, Option<Vec<u8>>) {
        (self.entries, self.next)
    }
}

/// Reads of the newest values that `shards` hold, no more than `quota` of
/// them.
#[derive(Debug)]
pub(super) struct Newest<'shards, S> {
    shards: &'shards S,
    quota: Quota,
}

impl<S> Clone for Newest<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Newest<'_, S> {}

impl<'shards, S: Shards> Newest<'shards, S> {
    /// Those on `shards`, within `quota`.
    pub(super) const fn new(shards: &'shards S, quota: Quota) -> Self {
        Self { shards, quota }
    }

    /// The values of `keys` of a crash fault tolerant `space`: a
    /// [`Call::Latest`] to each shard the keys lie on, again for the keys
    /// of a shard that split meanwhile.
    pub(super) async fn latest(
        self,
        space: SpaceId,
        keys: &[Vec<u8>],
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let mut read = Found::none(keys.len(), self.quota);
        let mut pauses = pauses();
        loop {
            let mut error = None;
            for (shard, places) in self.unread(space, keys, &read)? {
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
            self.shards.pause(pause).await;
        }
    }

    /// The places of the `keys` of `space` not `read` yet, by the
    /// shard that holds them, at most [`MOST_LATEST`] to a call.
    fn unread(
        self,
        space: SpaceId,
        keys: &[Vec<u8>],
        read: &Found,
    ) -> Result<Vec<(ShardId, Vec<usize>)>, Error> {
        let mut shards: BTreeMap<ShardId, Vec<usize>> = BTreeMap::new();
        for at in read.unread() {
            let Some(key) = keys.get(at) else { continue };
            let shard = self.shards.locate(space, key);
            let shard = shard.ok_or(Error::Unmapped(space))?;
            shards.entry(shard).or_default().push(at);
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
        let reply = glance(self.shards, shard, call).await?;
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

    /// The newest value of `key` on the Byzantine fault tolerant shard
    /// `shard`, in one round: one member proves it, as its committee
    /// certified it lately, or enough members agree on it. `None` when
    /// neither came, and the key is to be read at a version begun first.
    pub(super) async fn proven(self, shard: ShardId, key: &[u8]) -> Option<[Option<Vec<u8>>; 1]> {
        let call = Call::Latest(vec![key.to_vec()], Quota::MOST);
        let reply = glance(self.shards, shard, call).await;
        let Ok(Reply::Values(_, read)) = reply else {
            return None;
        };
        <[Option<Vec<u8>>; 1]>::try_from(read).ok()
    }

    /// What `key` holds on the Byzantine fault tolerant shard `shard`, and how
    /// long that lives, in one round, as [`Newest::proven`]. `None` when no
    /// member proved it.
    pub(super) async fn lasting(self, shard: ShardId, key: &[u8]) -> Option<[Option<Lasting>; 1]> {
        let call = Call::Stored(key.to_vec());
        let Ok(Reply::Values(_, read)) = glance(self.shards, shard, call).await else {
            return None;
        };
        let [held] = <[Option<Vec<u8>>; 1]>::try_from(read).ok()?;
        let Some(stored) = held else {
            return Some([None]);
        };
        let stored = Stored::read(&stored)?;
        Some([Some((stored.value().to_vec(), stored.lifetime()))])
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

/// Where one of the keys to read stands.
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

/// What was read so far: once that comes to more than the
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

    /// The places of the keys to read.
    fn unread(&self) -> impl Iterator<Item = usize> {
        let slots = self.slots.iter().enumerate();
        slots
            .filter(|(_, slot)| **slot == Slot::Unread)
            .map(|(at, _)| at)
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

#[cfg(test)]
mod tests {
    use oleaph_storage::{Failure, Quota};

    use super::{Found, unfit};

    #[test]
    fn what_fits_to_the_byte_is_found_and_a_byte_more_is_not() {
        let value = Some(vec![0; 10]);
        let weight = 2 * Quota::weigh(10);
        let found = |bytes| {
            let mut found = Found::none(2, Quota::of(bytes));
            found.put(&[1], vec![value.clone()]);
            found.put(&[0], vec![value.clone()]);
            found.values()
        };
        assert_eq!(found(weight), Ok(vec![value.clone(), value.clone()]));
        assert_eq!(found(weight - 1), Err(unfit(Failure::TooMuch(weight))));
    }
}
