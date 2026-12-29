//! When the bodies of old versions of apps go.
//!
//! A shard's log names a version by its digest alone, so a replica that
//! starts again may need the body of one that no app keeps any more. It goes
//! once no replica of any shard can go back that far, by the rules of
//! `specs/disuse`. The meta shard records, besides what the nodes report of
//! their images ([`ImageReport`]):
//!
//! ```text
//! left/<space u32 BE><digest>           the revision at which the space last
//!                                       left the body, u64 LE, and since when
//!                                       every replica is past it, in
//!                                       nanoseconds, u64 LE, once it is
//! ```
//!
//! A restore from an archive applies a shard's log again too, from an image
//! that the archive has. So a body goes only once the archive has a later
//! image of every shard than that: see [`Archived`]. What comes back of any
//! moment before then has the body in its meta shard.
//!
//! The keys of a crash fault tolerant space get to another shard by a split
//! alone, which starts from the state of the shard that splits.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Transaction};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Deadline, Digest, Editions, KvStateOn, Medium, Revision, Spans, WriteBatch};

use crate::apps::{APPS, APPS_END};
use crate::nodes::image::{IMAGES, IMAGES_END, ImageReport};
use crate::{Result, Unread};

/// The prefix of the key of every body that a space left.
const LEFT: &[u8] = b"left/";
/// The first key after those.
const LEFT_END: &[u8] = b"left0";

/// Which moments the archive of the cluster gives back without the bodies
/// left before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Archived {
    /// There is no archive.
    Nowhere,
    /// An image of every shard there was taken after this moment, by any
    /// node's clock; `None` when a shard has none yet.
    Since(Option<Deadline>),
}

impl Archived {
    /// Whether nothing that is archived needs a body that no replica needed
    /// at `past`.
    fn is_past(self, past: Deadline) -> bool {
        match self {
            Self::Nowhere => true,
            Self::Since(since) => since.is_some_and(|since| since >= past),
        }
    }
}

/// How a space left a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Left {
    /// The first revision of the space at which none of its apps kept it.
    since: Revision,
    /// The moment from which on every replica was known to be past that.
    past: Option<Deadline>,
}

impl Left {
    /// At `since`.
    const fn at(since: Revision) -> Self {
        Self { since, past: None }
    }

    /// The record of it.
    fn encode(self) -> Vec<u8> {
        let since = self.since.get().to_le_bytes();
        let past = self.past.map(|past| past.nanos().to_le_bytes());
        [&since[..], past.as_ref().map_or(&[], |past| &past[..])].concat()
    }

    fn decode(record: &[u8]) -> std::result::Result<Self, DecodeError> {
        let mut reader = Reader::new(record);
        let since = Revision::new(reader.read()?);
        let past = if reader.remaining() == 0 {
            None
        } else {
            Some(Deadline::from_nanos(reader.read()?))
        };
        reader.finish()?;
        Ok(Self { since, past })
    }
}

/// Records in `txn` that an app of `space` keeps the versions `now` from
/// `revision` on, where it kept those `before`.
pub(in crate::apps) fn turn(
    txn: &mut impl Transaction,
    (space, revision): (SpaceId, Revision),
    before: Option<&Editions>,
    now: Option<&Editions>,
) {
    let kept: BTreeSet<Digest> = now.into_iter().flat_map(Editions::all).collect();
    for digest in before.into_iter().flat_map(Editions::all) {
        if !kept.contains(&digest) {
            txn.put(left_key(space, digest), Left::at(revision).encode());
        }
    }
    for digest in kept {
        txn.delete(left_key(space, digest));
    }
}

/// Whether the meta shard's state `kv` has a body that a space left.
///
/// # Errors
///
/// When the medium fails.
pub fn is_any_left<M: Medium>(kv: &KvStateOn<M>) -> std::result::Result<bool, M::Error> {
    let mut left = kv.range(Bound::Included(LEFT), Bound::Excluded(LEFT_END));
    Ok(left.next().transpose()?.is_some())
}

/// What to change in the meta shard's state `kv` before a cluster starts
/// again from it, with the apps of each space at `revision`.
///
/// No node reported anything there, and any shard may still be from before
/// that revision.
///
/// # Errors
///
/// When the medium fails, or a record does not decode.
pub fn restarted<M: Medium>(
    kv: &KvStateOn<M>,
    revision: impl Fn(SpaceId) -> Revision,
) -> std::result::Result<WriteBatch, Unread<M::Error>> {
    let mut batch = WriteBatch::new();
    for entry in kv.range(Bound::Included(IMAGES), Bound::Excluded(IMAGES_END)) {
        let (key, _) = entry.map_err(Unread::Medium)?;
        batch = batch.delete(key);
    }
    for entry in kv.range(Bound::Included(LEFT), Bound::Excluded(LEFT_END)) {
        let (key, _) = entry.map_err(Unread::Medium)?;
        let (space, _) = left_of(&key)?;
        batch = batch.put(key, Left::at(revision(space)).encode());
    }
    Ok(batch)
}

/// Deletes in `txn` the bodies that nothing needs any more at `now`, with
/// the parts of theirs that no other body has.
///
/// It also notes which no replica needs, for when nothing `archived` does
/// either: how many it deleted, or `None` when it changed nothing.
///
/// # Errors
///
/// When the medium fails, or a record does not decode.
pub(crate) fn discard(
    txn: &mut impl Transaction,
    now: Deadline,
    archived: Archived,
) -> Result<Option<usize>> {
    let mut bodies = lefts(txn)?;
    if bodies.is_empty() {
        return Ok(None);
    }
    let images = Images::read(txn)?;
    let mut changed = images.forget_strangers(txn);
    for ((space, digest), left) in &mut bodies {
        if left.past.is_none() && images.are_past(*space, left.since) {
            left.past = Some(now);
            txn.put(left_key(*space, *digest), left.encode());
            changed = true;
        }
    }
    let mut needed = kept(txn)?;
    for ((_, digest), left) in &bodies {
        if left.past.is_none_or(|past| !archived.is_past(past)) {
            let _new = needed.insert(*digest);
        }
    }
    bodies.retain(|(_, digest), _| !needed.contains(digest));
    if bodies.is_empty() {
        return Ok(changed.then_some(0));
    }
    let gone: BTreeSet<Digest> = bodies.keys().map(|(_, digest)| *digest).collect();
    for (space, digest) in bodies.into_keys() {
        txn.delete(left_key(space, digest));
    }
    super::delete(txn, &gone)?;
    Ok(Some(gone.len()))
}

/// What every space left.
fn lefts(txn: &mut impl Transaction) -> Result<BTreeMap<(SpaceId, Digest), Left>> {
    let mut left = BTreeMap::new();
    for (key, record) in txn.range(Bound::Included(LEFT), Bound::Excluded(LEFT_END))? {
        let _new = left.insert(left_of(&key)?, Left::decode(&record)?);
    }
    Ok(left)
}

/// The bodies of every version that an app keeps.
fn kept(txn: &mut impl Transaction) -> Result<BTreeSet<Digest>> {
    let mut kept = BTreeSet::new();
    for (_, record) in txn.range(Bound::Included(APPS), Bound::Excluded(APPS_END))? {
        kept.extend(Editions::decode(&mut Reader::new(&record))?.all());
    }
    Ok(kept)
}

/// What the nodes reported of their images: for each space, by shard and the
/// members that the replica knew of.
struct Images(BTreeMap<SpaceId, BTreeMap<(ShardId, u64), Vec<ImageReport>>>);

impl Images {
    fn read(txn: &mut impl Transaction) -> Result<Self> {
        let mut images = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
        for (key, value) in txn.range(Bound::Included(IMAGES), Bound::Excluded(IMAGES_END))? {
            let image = ImageReport::read(&key, &value)?;
            let placement = image.placement();
            let known = (placement.id(), placement.membership());
            let space = images.entry(placement.shard().space()).or_default();
            space.entry(known).or_default().push(image);
        }
        Ok(Self(images))
    }

    /// Whether no replica of `space` can go back to before `since`: the
    /// shards of which every member is past it have every key.
    fn are_past(&self, space: SpaceId, since: Revision) -> bool {
        let mut covered = Spans::EMPTY;
        for alike in self.0.get(&space).into_iter().flat_map(BTreeMap::values) {
            let past: Vec<_> = alike
                .iter()
                .filter(|image| image.revision() >= since)
                .collect();
            if !is_whole(&past) {
                continue;
            }
            // One that split since may say so in some images alone.
            let keys = past.iter().map(|image| image.placement().shard().keys());
            let shared = keys.cloned().reduce(|one, other| one.within(&other));
            for span in shared.iter().flat_map(Spans::iter) {
                covered.insert(&span);
            }
        }
        covered.holds(Bound::Unbounded, Bound::Unbounded)
    }

    /// Deletes in `txn` what those reported who are no members since every
    /// member said so: whether there was any.
    fn forget_strangers(&self, txn: &mut impl Transaction) -> bool {
        let mut some = false;
        let mut members: BTreeMap<ShardId, &BTreeSet<NodeId>> = BTreeMap::new();
        // The latest members come first.
        let known = self.0.values().flat_map(|shards| shards.iter().rev());
        for ((shard, _), alike) in known {
            let Some(members) = members.get(shard) else {
                let all: Vec<_> = alike.iter().collect();
                let first = alike.first().filter(|_| is_whole(&all));
                members.extend(first.map(|image| (*shard, image.placement().replicas())));
                continue;
            };
            for image in alike
                .iter()
                .filter(|image| !members.contains(&image.node()))
            {
                txn.delete(image.key());
                some = true;
            }
        }
        some
    }
}

/// Whether `alike`, which know of the same members of a shard, are of all of
/// them.
fn is_whole(alike: &[&ImageReport]) -> bool {
    let nodes: BTreeSet<NodeId> = alike.iter().map(|image| image.node()).collect();
    alike
        .first()
        .is_some_and(|image| image.placement().replicas().is_subset(&nodes))
}

/// The key of the record that `space` left the body of `digest`.
fn left_key(space: SpaceId, digest: Digest) -> Vec<u8> {
    [LEFT, &space.get().to_be_bytes(), &named(digest)].concat()
}

/// The space and the body of the key that [`left_key`] made.
fn left_of(key: &[u8]) -> std::result::Result<(SpaceId, Digest), DecodeError> {
    let left = key.strip_prefix(LEFT).ok_or(DecodeError::Invalid)?;
    let (space, encoded) = left.split_first_chunk().ok_or(DecodeError::Truncated)?;
    let mut reader = Reader::new(encoded);
    let digest = Digest::decode(&mut reader)?;
    reader.finish()?;
    Ok((SpaceId::new(u32::from_be_bytes(*space)), digest))
}

/// `digest` in a key.
fn named(digest: Digest) -> Vec<u8> {
    let mut named = Vec::new();
    digest.encode(&mut named);
    named
}

#[cfg(test)]
mod tests;
