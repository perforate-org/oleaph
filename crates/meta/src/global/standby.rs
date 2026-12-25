//! Whom to seat in a member's place: a node that keeps no replica of the
//! registry reads the registry's keys that say so from proofs that the
//! registry's committee certified, one that keeps it from its own replica,
//! and either judges as the registry would.
//!
//! Every member of a shard that read the same version of the registry
//! seats the same node, by the same change, so that their endorsements of
//! it gather into one.

use std::collections::BTreeMap;
use std::ops::Bound;

use oleaph_bft::dag::Course;
use oleaph_bft::{Change, Committee, Entries};
use oleaph_crypto::VerifyingKey;
use oleaph_shard::{Ceiling, ShardId};
use oleaph_storage::{Command, FieldedState, KvState, Span, Sure as _, Version, WriteBatch};

use super::enrolment::Pledge;
use super::registry::{Refusal, Registry, pledging_spans, shard_key, standby_spans};

/// The registry's keys that say whom to seat in a member's place.
///
/// They are every shard's standing, every node, where each listens and the
/// key it votes with next, and the requirements, which also say when a shard
/// splits.
#[derive(Debug, Clone)]
pub struct Standby {
    kv: FieldedState,
}

impl Standby {
    /// The spans of the registry's keys it reads, each to prove apart.
    #[must_use]
    pub fn spans() -> Vec<Span> {
        standby_spans()
    }

    /// The spans of the registry's keys that [`Standby::awaits`] reads of
    /// `pledge`, each to prove apart.
    #[must_use]
    pub fn pledging(pledge: &Pledge) -> Vec<Span> {
        pledging_spans(pledge)
    }

    /// Whether the registry would take `pledge` of its node, which is
    /// enrolled under `enrolment`: it records the node so, and the node
    /// never pledged that key.
    ///
    /// # Errors
    ///
    /// When the registry's keys do not read.
    pub fn awaits(&self, pledge: &Pledge, enrolment: &VerifyingKey) -> Result<bool, Refusal> {
        Registry::awaits(&self.kv, pledge, enrolment)
    }

    /// The registry's keys `entries`, read in [`Standby::spans`].
    #[must_use]
    pub fn new(entries: Entries) -> Self {
        let batch = entries
            .into_iter()
            .fold(WriteBatch::new(), |batch, (key, value)| {
                batch.put(key, value)
            });
        let mut kv = KvState::default();
        let _outcome = kv.apply(Version::new(1), Command::Kv(batch)).sure();
        Self {
            kv: kv.into_medium(),
        }
    }

    /// The registry's keys that `kv`, a replica's own state of it, holds
    /// in [`Standby::spans`]: for a node that keeps the registry, which
    /// needs no proof of what it decided itself.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn kept(kv: &FieldedState) -> Result<Self, Refusal> {
        let spans = Self::spans();
        let entries = spans.iter().flat_map(|span| {
            kv.range(Bound::Included(span.start()), Bound::Unbounded)
                .take_while(|record| !matches!(record, Ok((key, _)) if !span.contains(key)))
                .map(|record| record.map(|(key, value)| (key.into_owned(), value.into_owned())))
        });
        Ok(Self::new(entries.collect::<Result<Vec<_>, _>>()?))
    }

    /// How large the registry lets a shard grow before its committee
    /// splits it, as its requirements say.
    ///
    /// # Errors
    ///
    /// When the requirements do not read.
    pub fn ceiling(&self) -> Result<Ceiling, Refusal> {
        Ok(Registry::requirements(&self.kv)?.ceiling())
    }

    /// Whether the keys record `shard`: false for a shard that keeps no
    /// registry, read as [`Standby::kept`].
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn records(&self, shard: ShardId) -> Result<bool, Refusal> {
        Ok(self.kv.get(&shard_key(shard))?.is_some())
    }

    /// The change that hands `shard`, whose epoch goes as `course` tells
    /// and shows that a member clearly stopped, on to the committee with a standby node in that member's place, in the epoch
    /// after: of the member of the least id, if a node fits.
    ///
    /// Where no node fits any of them and one is among those that lead the
    /// shard's rounds in turn, the change hands the shard on to the same
    /// committee: the epoch after is led without the members that helped
    /// this one on least. So it does once the epoch is of the age the
    /// registry requires keys to be renewed at.
    ///
    /// The change names a member that stays by the key it pledged, if it
    /// pledged one that seated it nowhere yet, for a committee to seat it
    /// anew that lost the key it votes with: one that has it posts another
    /// in the shard's blocks, which counts.
    ///
    /// # Errors
    ///
    /// When the registry's keys do not read, or do not record the shard
    /// in that epoch.
    pub fn change(&self, shard: ShardId, course: &Course) -> Result<Option<Change>, Refusal> {
        let standing = Registry::recorded_shards(&self.kv)?
            .remove(&shard)
            .ok_or(Refusal::Unknown(shard))?;
        if standing.epoch() != course.epoch() {
            return Err(Refusal::Behind(shard, standing.epoch()));
        }
        let requirements = Registry::requirements(&self.kv)?;
        let assessment = requirements.lapses().assess(course.tracks());
        let committee = standing.vouchers().committee();
        let next = course.epoch().next();
        for stopped in assessment.stopped() {
            let Some(successor) = Registry::replacement(&self.kv, committee, *stopped)? else {
                continue;
            };
            let listening = successor.listening();
            let peers = standing
                .peers()
                .iter()
                .filter(|(member, _)| *member != stopped)
                .map(|(member, peer)| (*member, peer.clone()))
                .chain(std::iter::once((
                    listening.node(),
                    listening.peer().clone(),
                )))
                .collect();
            let seated = self.pledged(successor.committee())?;
            return Ok(next.and_then(|after| Change::new(after, seated?, peers)));
        }
        // No node stands by for a member that stopped: the same committee
        // in the epoch after leads without it, since an epoch is led by
        // the members that helped the one before on most. Once it leads
        // no round, the committee waits for it no more, and stays until
        // its keys are due.
        let led = assessment.stopped().is_disjoint(course.leading());
        if led && course.age() < requirements.term().length() {
            return Ok(None);
        }
        let seated = self.pledged(committee)?;
        Ok(next.and_then(|after| Change::new(after, seated?, standing.peers().clone())))
    }

    /// `committee` with each member that pledged a key which seated it
    /// nowhere yet under that. `None` if two would share a key.
    fn pledged(&self, committee: &Committee) -> Result<Option<Committee>, Refusal> {
        let mut members = BTreeMap::new();
        for member in committee.members() {
            let pledged = Registry::pledged(&self.kv, member)?;
            let key = pledged.as_ref().map(Pledge::key);
            if let Some(key) = key.or_else(|| committee.key(member)) {
                let _new = members.insert(member, key.clone());
            }
        }
        Ok(Committee::new(members).ok())
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::Ceiling;
    use oleaph_storage::FieldedState;

    use super::Standby;

    #[test]
    fn a_registry_that_requires_nothing_yet_splits_bft_shards_above_the_default() {
        let standby = Standby::kept(&FieldedState::default()).unwrap();
        assert_eq!(standby.ceiling(), Ok(Ceiling::BFT), "128 MiB");
    }
}
