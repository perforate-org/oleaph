//! Where one shard is: its descriptor and its replicas.

use oleaph_levels::Course;
use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Replicated};
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};

/// A shard as the registry records it: the shard, the nodes in its
/// membership, and the log entry of that membership in the shard's own
/// log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    shard: Shard,
    replicas: BTreeSet<NodeId>,
    /// Those of the replicas that do not vote.
    learners: BTreeSet<NodeId>,
    membership: u64,
    /// The course it is on, where its log says one and its leader told.
    course: Option<Course>,
}

/// What a report did to the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reported {
    /// The registry now records the placement.
    Recorded,
    /// The registry records a newer placement of the shard already, or the
    /// same one: it kept that.
    Stale,
}

const RECORDED: u8 = 1;
const STALE: u8 = 2;

impl Reported {
    /// Appends `1 recorded | 2 stale`.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Recorded => RECORDED,
            Self::Stale => STALE,
        });
    }

    /// Reads what [`Reported::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            RECORDED => Ok(Self::Recorded),
            STALE => Ok(Self::Stale),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Placement {
    /// `shard` on `replicas`, voters all, whose membership is the entry at index
    /// `membership` of the shard's log.
    #[must_use]
    pub const fn new(shard: Shard, replicas: BTreeSet<NodeId>, membership: u64) -> Self {
        Self {
            shard,
            replicas,
            learners: BTreeSet::new(),
            membership,
            course: None,
        }
    }

    /// Where `replica`'s shard is, as `replica` knows it.
    #[must_use]
    pub fn of(replica: &impl Replicated) -> Self {
        let members = replica.members();
        let ids = members.peers().map(|(id, _)| id);
        let (voters, learners) = ids.partition(|id| members.votes(*id));
        Self::new(replica.shard(), voters, members.position()).with_learners(learners)
    }

    /// The same, with replicas on `learners` too, which do not vote.
    #[must_use]
    pub fn with_learners(mut self, learners: BTreeSet<NodeId>) -> Self {
        self.replicas.extend(&learners);
        self.learners = learners;
        self
    }

    /// The same, of a shard that is on `course`.
    #[must_use]
    pub const fn on(mut self, course: Course) -> Self {
        self.course = Some(course);
        self
    }

    /// The course the shard is on, if its leader told.
    #[must_use]
    pub const fn course(&self) -> Option<Course> {
        self.course
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> &Shard {
        &self.shard
    }

    /// The shard's id.
    #[must_use]
    pub const fn id(&self) -> ShardId {
        self.shard.id()
    }

    /// Whether the shard is of one of `spaces`.
    pub(crate) fn is_among(&self, spaces: &BTreeSet<SpaceId>) -> bool {
        spaces.contains(&self.shard.space())
    }

    /// The nodes that hold a replica of it, voters and learners.
    #[must_use]
    pub const fn replicas(&self) -> &BTreeSet<NodeId> {
        &self.replicas
    }

    /// The nodes whose replicas vote: those that can lead it.
    #[must_use]
    pub fn voters(&self) -> BTreeSet<NodeId> {
        self.replicas.difference(&self.learners).copied().collect()
    }

    /// The nodes that hold a replica that does not vote.
    #[must_use]
    pub const fn learners(&self) -> &BTreeSet<NodeId> {
        &self.learners
    }

    /// The index of the shard's log at which the replicas became these: zero
    /// until a change of them is reported.
    #[must_use]
    pub const fn membership(&self) -> u64 {
        self.membership
    }

    /// Whether this placement is newer than `other`, a placement of the
    /// same shard: a later epoch, or the same epoch and a later membership,
    /// or both the same and a later course.
    #[must_use]
    pub fn supersedes(&self, other: &Self) -> bool {
        self.order() > other.order()
    }

    fn order(&self) -> (Epoch, u64, Option<u64>) {
        let turn = self.course.map(Course::turn);
        (self.shard.epoch(), self.membership, turn)
    }

    /// Writes the placement as `shard | membership u64 | count u32 | id
    /// u64 ... | count u32 | id u64 ... | 0 or 1 course`, the shard as
    /// [`Shard::encode`] writes it, and of the ids those that do not vote
    /// again.
    ///
    /// # Errors
    ///
    /// When `out` fails, or a key or the replica set is too long for its
    /// prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        self.shard.encode(out)?;
        out.write_all(&self.membership.to_le_bytes())?;
        put_ids(out, &self.replicas)?;
        put_ids(out, &self.learners)?;
        let mut course = vec![u8::from(self.course.is_some())];
        if let Some(on) = self.course {
            on.encode(&mut course);
        }
        out.write_all(&course)
    }

    /// Decodes what [`Placement::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` is not one whole placement, or names a replica twice
    /// or out of order, or a learner that is no replica.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let shard = Shard::decode(&mut reader)?;
        let membership = reader.read()?;
        let replicas = read_ids(&mut reader)?;
        let learners = read_ids(&mut reader)?;
        let course = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Course::decode(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        if !learners.is_subset(&replicas) {
            return Err(DecodeError::Invalid);
        }
        Ok(Self {
            shard,
            replicas,
            learners,
            membership,
            course,
        })
    }
}

/// Writes `ids` as `count u32 | id u64 ...`.
fn put_ids(out: &mut (impl Write + ?Sized), ids: &BTreeSet<NodeId>) -> io::Result<()> {
    let count = u32::try_from(ids.len()).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())?;
    ids.iter()
        .try_for_each(|id| out.write_all(&id.get().to_le_bytes()))
}

/// Reads what [`put_ids`] wrote off the front of `reader`.
fn read_ids(reader: &mut Reader<'_>) -> Result<BTreeSet<NodeId>, DecodeError> {
    let count: u32 = reader.read()?;
    let mut ids = BTreeSet::new();
    for _ in 0..count {
        let id = NodeId::new(reader.read()?);
        // Strictly ascending, so no id comes twice.
        if ids.last().is_some_and(|last| *last >= id) {
            return Err(DecodeError::Invalid);
        }
        let _new: bool = ids.insert(id);
    }
    Ok(ids)
}

/// The shard, then `on` and its replicas: `s1 [, m) at e1 on n1 n2`.
impl fmt::Display for Placement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} on", self.shard)?;
        for id in &self.replicas {
            write!(f, " {id}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;

    use oleaph_codec::DecodeError;
    use oleaph_consensus::NodeId;
    use oleaph_levels::{Course, Release, Step};
    use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
    use oleaph_storage::{End, Span};
    use proptest::prelude::*;

    use super::Placement;

    const FIRST: Course = Course::first(Release::OURS);

    pub(crate) fn shards() -> impl Strategy<Value = Shard> {
        (
            any::<u32>(),
            any::<u64>(),
            any::<u64>(),
            proptest::collection::vec(any::<u8>(), 0..4),
        )
            .prop_map(|(space, id, epoch, start)| {
                let span = Span::new(start, End::Unbounded).unwrap();
                let space = SpaceId::new(space);
                Shard::new(space, ShardId::new(id), span, Epoch::new(epoch))
            })
    }

    pub(crate) fn placements() -> impl Strategy<Value = Placement> {
        (
            shards(),
            proptest::collection::btree_set(any::<u64>(), 0..6),
            proptest::collection::btree_set(any::<u64>(), 0..3),
            any::<u64>(),
        )
            .prop_map(|(shard, voters, learners, membership)| {
                let voters = voters.into_iter().map(NodeId::new).collect();
                let learners = learners.into_iter().map(NodeId::new).collect();
                Placement::new(shard, voters, membership).with_learners(learners)
            })
            .prop_flat_map(|placement| {
                let on = placement.clone().on(FIRST);
                prop_oneof![Just(placement), Just(on)]
            })
    }

    fn placement(epoch: u64, membership: u64) -> Placement {
        let replicas = BTreeSet::from([NodeId::new(1), NodeId::new(2)]);
        let shard = Shard::new(
            SpaceId::DEFAULT,
            ShardId::FIRST,
            Span::FULL,
            Epoch::new(epoch),
        );
        Placement::new(shard, replicas, membership)
    }

    #[test]
    fn later_epochs_then_later_memberships_supersede() {
        let base = placement(1, 5);
        assert_eq!(base.membership(), 5);
        assert!(placement(2, 0).supersedes(&base), "a later epoch");
        assert!(placement(1, 6).supersedes(&base), "a later membership");
        assert!(!base.supersedes(&base), "not itself");
        let (on, raised) = (base.clone().on(FIRST), FIRST.then(Step::Raise).unwrap());
        assert!(on.supersedes(&base), "its leader told its course");
        assert!(!base.supersedes(&on));
        assert!(base.clone().on(raised).supersedes(&on), "a later course");
        assert!(placement(1, 6).supersedes(&base.clone().on(raised)));
        assert!(!placement(0, 9).supersedes(&base), "an earlier epoch");
        assert!(!placement(1, 4).supersedes(&base), "an earlier membership");
        assert_eq!(
            base.shard(),
            &Shard::new(SpaceId::DEFAULT, ShardId::FIRST, Span::FULL, Epoch::new(1)),
            "shard"
        );
        assert_eq!(base.replicas().len(), 2, "replicas");
        assert_eq!(base.id(), ShardId::FIRST, "id");
        assert_eq!(
            base.to_string(),
            "s1 [, ..) at e1 in sp0 on n1 n2",
            "display"
        );
    }

    #[test]
    fn replicas_out_of_order_or_twice_are_rejected() {
        let mut out = Vec::new();
        placement(1, 5).encode(&mut out).unwrap();
        // Two ids, then no learners and no course.
        let (head, rest) = out.split_at(out.len().checked_sub(21).unwrap());
        let (ids, none) = rest.split_at(16);
        let (one, two) = ids.split_at(8);
        let swapped = [head, two, one, none].concat();
        assert_eq!(
            Placement::decode(&swapped),
            Err(DecodeError::Invalid),
            "out of order"
        );
        let twice = [head, one, one, none].concat();
        assert_eq!(
            Placement::decode(&twice),
            Err(DecodeError::Invalid),
            "twice"
        );
        let stranger = [head, ids, &1_u32.to_le_bytes(), &3_u64.to_le_bytes(), &[0]].concat();
        assert_eq!(
            Placement::decode(&stranger),
            Err(DecodeError::Invalid),
            "a learner that is no replica"
        );
        let longer = [out.as_slice(), &[0]].concat();
        assert_eq!(
            Placement::decode(&longer),
            Err(DecodeError::Trailing),
            "trailing"
        );
    }

    #[test]
    fn a_learner_holds_a_replica_but_does_not_vote() {
        let learner = BTreeSet::from([NodeId::new(3)]);
        let placement = placement(1, 5).with_learners(learner.clone());
        assert_eq!(placement.replicas().len(), 3);
        assert_eq!(placement.voters(), [1, 2].map(NodeId::new).into());
        assert_eq!(placement.learners(), &learner);
    }

    proptest! {
        #[test]
        fn placements_roundtrip(placement in placements()) {
            let mut out = Vec::new();
            placement.encode(&mut out).unwrap();
            prop_assert_eq!(Placement::decode(&out), Ok(placement));
            for cut in 0..out.len() {
                let (head, _) = out.split_at(cut);
                prop_assert!(Placement::decode(head).is_err(), "cut at {}", cut);
            }
        }
    }
}
