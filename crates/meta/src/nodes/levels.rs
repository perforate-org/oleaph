//! Which level the shards of the region's crash fault tolerant spaces do
//! commands by, and which levels its nodes know (`specs/levels`).
//!
//! The meta shard decides on one [`Course`] after the other for all of them, and
//! for itself, and records the last as `course`. Each shard takes it by its own
//! log: its leader has it do so, and tells which one it is on with the shard's
//! [`Placement`](crate::Placement).
//!
//! It raises the level once every node told that it knows the next one, and every
//! shard took the course before. It waits [`PATIENCE`] first, so that the nodes
//! may still go back alone, unless the operator does not want to wait, and not
//! while the operator holds it.
//!
//! ```text
//! heading = course | pace u8                  (1 by itself, 2 held)
//! known   = node u64 | newest u32 | since u64 (ns since 1970)
//! levels  = 0 | 1 heading, count u32 known*   (by node)
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::time::{Duration, SystemTime};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_levels::{Course, Level, Release, Step};
use oleaph_shard::ShardId;
use oleaph_storage::{Deadline, KvStateOn, Medium};

use crate::Unread;

/// The key of the last course decided on.
pub(crate) const COURSE: &[u8] = b"course";
/// The prefix of the key of what each node knows.
const KNOWN: &[u8] = b"release/";
/// The first key after every one of them.
const KNOWN_END: &[u8] = b"release0";

/// How long the meta shard waits to raise the level from when the last node told
/// that it knows the next one.
pub const PATIENCE: Duration = Duration::from_secs(24 * 60 * 60);

const BY_ITSELF: u8 = 1;
const HELD: u8 = 2;

/// Whether the meta shard raises the level by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Pace {
    /// Once it waited [`PATIENCE`].
    ByItself,
    /// Only as the operator says.
    Held,
}

/// The course the meta shard decided on last, and how it goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heading {
    course: Course,
    pace: Pace,
}

impl Heading {
    /// On `course`, and on from there by itself.
    #[must_use]
    pub const fn new(course: Course) -> Self {
        Self {
            course,
            pace: Pace::ByItself,
        }
    }

    /// The course all shards are to take.
    #[must_use]
    pub const fn course(&self) -> Course {
        self.course
    }

    /// Whether the level goes up by itself.
    #[must_use]
    pub const fn pace(&self) -> Pace {
        self.pace
    }

    /// The same course, at `pace`.
    #[must_use]
    pub const fn at(self, pace: Pace) -> Self {
        Self { pace, ..self }
    }

    /// What comes after it by `step`, if it may go on by that. After it went
    /// back, it stays there until the operator says otherwise.
    #[must_use]
    pub fn then(self, step: Step) -> Option<Self> {
        let next = Self::new(self.course.then(step)?);
        Some(match step {
            Step::Lower => next.at(Pace::Held),
            Step::Raise | Step::Settle | _ => next,
        })
    }

    /// Whether it may be recorded in place of `record`, if there is one: as the
    /// next course, or the same at another pace.
    pub(crate) fn replaces(self, record: Option<&[u8]>) -> Result<bool, DecodeError> {
        Ok(self.follows(Self::from_record(record)?))
    }

    fn follows(self, recorded: Option<Self>) -> bool {
        recorded.is_none_or(|last| {
            let steps = [Step::Raise, Step::Lower, Step::Settle];
            let mut next = steps.into_iter().filter_map(|step| last.then(step));
            let is_next = next.any(|next| next.course == self.course);
            is_next || (last.course == self.course && last.pace != self.pace)
        })
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        self.course.encode(out);
        out.push(match self.pace {
            Pace::ByItself => BY_ITSELF,
            Pace::Held => HELD,
        });
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let course = Course::decode(reader)?;
        let pace = match reader.read::<u8>()? {
            BY_ITSELF => Pace::ByItself,
            HELD => Pace::Held,
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self { course, pace })
    }

    /// The value of its record.
    pub(crate) fn record(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode(&mut out);
        out
    }

    /// The one that the record `value` holds, if there is one.
    fn from_record(value: Option<&[u8]>) -> Result<Option<Self>, DecodeError> {
        let Some(value) = value else {
            return Ok(None);
        };
        let mut reader = Reader::new(value);
        let heading = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(Some(heading))
    }
}

/// The release a node runs, by the newest level that it knows, and since when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Known {
    node: NodeId,
    newest: Level,
    since: Deadline,
}

impl Known {
    /// `node` runs `release` since `since`.
    #[must_use]
    pub fn new(node: NodeId, release: Release, since: SystemTime) -> Self {
        Self {
            node,
            newest: release.newest(),
            since: Deadline::of(since),
        }
    }

    /// The node.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// Its release.
    #[must_use]
    pub const fn release(&self) -> Release {
        Release::of(self.newest)
    }

    pub(crate) fn key(&self) -> Vec<u8> {
        [KNOWN, &self.node.get().to_be_bytes()].concat()
    }

    pub(crate) fn value(&self) -> Vec<u8> {
        let mut out = self.newest.get().to_le_bytes().to_vec();
        out.extend_from_slice(&self.since.nanos().to_le_bytes());
        out
    }

    /// Whether the record `value` says so already, if of an earlier moment.
    pub(crate) fn is_told_by(&self, value: &[u8]) -> bool {
        value.starts_with(&self.newest.get().to_le_bytes())
    }

    fn from_record(key: &[u8], value: &[u8]) -> Result<Self, DecodeError> {
        let id = key.strip_prefix(KNOWN).ok_or(DecodeError::Invalid)?;
        let id: [u8; 8] = id.try_into().map_err(|_| DecodeError::Invalid)?;
        let mut reader = Reader::new(value);
        let known = Self::of(NodeId::new(u64::from_be_bytes(id)), &mut reader)?;
        reader.finish()?;
        Ok(known)
    }

    fn of(node: NodeId, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let newest = Level::new(reader.read()?).ok_or(DecodeError::Invalid)?;
        let since = Deadline::from_nanos(reader.read()?);
        Ok(Self {
            node,
            newest,
            since,
        })
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.node.get().to_le_bytes());
        out.extend_from_slice(&self.value());
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let node = NodeId::new(reader.read()?);
        Self::of(node, reader)
    }
}

/// What the meta shard records of levels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Levels {
    heading: Option<Heading>,
    known: BTreeMap<NodeId, Known>,
}

impl Levels {
    pub(crate) fn read<M: Medium>(kv: &KvStateOn<M>) -> Result<Self, Unread<M::Error>> {
        let heading = kv.get(COURSE).map_err(Unread::Medium)?;
        let heading = Heading::from_record(heading.as_deref())?;
        let mut known = BTreeMap::new();
        for entry in kv.range(Bound::Included(KNOWN), Bound::Excluded(KNOWN_END)) {
            let (key, value) = entry.map_err(Unread::Medium)?;
            let node = Known::from_record(&key, &value)?;
            let _earlier: Option<Known> = known.insert(node.node, node);
        }
        Ok(Self { heading, known })
    }

    pub(crate) const fn heading(&self) -> Option<Heading> {
        self.heading
    }

    pub(crate) fn known(&self, node: NodeId) -> Option<&Known> {
        self.known.get(&node)
    }

    /// What holds the next level up, where `nodes` are in the cluster and
    /// `shards` tell which course each shard is on.
    pub(crate) fn lacking(
        &self,
        nodes: &BTreeSet<NodeId>,
        shards: impl IntoIterator<Item = (ShardId, Option<Course>)>,
    ) -> Result<Ready, Lacking> {
        let heading = self.heading.ok_or(Lacking::Course)?;
        let Some(raised) = heading.then(Step::Raise) else {
            return Err(Lacking::Settling);
        };
        let level = raised.course.level();
        let knows = |node: &NodeId| {
            let known = self.known(*node);
            known.is_some_and(|known| known.release().knows(level))
        };
        let behind: BTreeSet<_> = nodes.iter().copied().filter(|node| !knows(node)).collect();
        if !behind.is_empty() {
            return Err(Lacking::Nodes(behind));
        }
        let taken = Some(heading.course);
        let others = shards.into_iter().filter(|(_, course)| *course != taken);
        let others: BTreeSet<_> = others.map(|(shard, _)| shard).collect();
        if !others.is_empty() {
            return Err(Lacking::Shards(others));
        }
        let since = nodes.iter().filter_map(|node| self.known(*node));
        Ok(Ready {
            raised,
            pace: heading.pace,
            since: since
                .map(|known| known.since)
                .max()
                .unwrap_or(Deadline::ZERO),
        })
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        match &self.heading {
            None => out.push(0),
            Some(heading) => {
                out.push(1);
                heading.encode(out);
            }
        }
        let count = u32::try_from(self.known.len()).map_err(std::io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for known in self.known.values() {
            known.encode(out);
        }
        Ok(())
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let heading = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Heading::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        let mut known = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let node = Known::decode(reader)?;
            // Above the last, so in order and once.
            if known
                .last_key_value()
                .is_some_and(|(last, _)| *last >= node.node)
            {
                return Err(DecodeError::Invalid);
            }
            let _earlier: Option<Known> = known.insert(node.node, node);
        }
        Ok(Self { heading, known })
    }
}

/// That every node and every shard is ready for the next level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ready {
    raised: Heading,
    pace: Pace,
    since: Deadline,
}

impl Ready {
    /// What to record to raise the level.
    #[must_use]
    pub const fn raised(&self) -> Heading {
        self.raised
    }

    /// How long the meta shard still waits at `now` before it raises the level by
    /// itself. `None` when the operator holds it.
    #[must_use]
    pub fn rest(&self, now: SystemTime) -> Option<Duration> {
        let waited = Deadline::of(now).since(self.since);
        (self.pace == Pace::ByItself).then(|| PATIENCE.saturating_sub(waited))
    }
}

/// Why the level cannot go up.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Lacking {
    /// The meta shard did not record the first course yet.
    Course,
    /// The last one is not settled.
    Settling,
    /// These nodes did not tell that they know the next one.
    Nodes(BTreeSet<NodeId>),
    /// These shards are not known to have taken the last course.
    Shards(BTreeSet<ShardId>),
}

#[cfg(test)]
pub(crate) mod tests {
    use proptest::prelude::*;

    use super::*;

    const FIRST: Course = Course::first(Release::OURS);

    fn next() -> Release {
        Release::of(FIRST.level().next())
    }

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(secs))
            .unwrap()
    }

    fn levels(heading: Heading, known: &[(u64, Release, u64)]) -> Levels {
        let known = known
            .iter()
            .map(|(node, release, since)| Known::new(NodeId::new(*node), *release, at(*since)));
        Levels {
            heading: Some(heading),
            known: known.map(|known| (known.node, known)).collect(),
        }
    }

    fn nodes(ids: &[u64]) -> BTreeSet<NodeId> {
        ids.iter().copied().map(NodeId::new).collect()
    }

    pub(crate) fn headings() -> impl Strategy<Value = Heading> {
        (0_u8..4, any::<bool>()).prop_map(|(steps, held)| {
            let course = (0..steps).fold(FIRST, |course, _| {
                course
                    .then(Step::Raise)
                    .or_else(|| course.then(Step::Settle))
                    .unwrap()
            });
            let pace = if held { Pace::Held } else { Pace::ByItself };
            Heading::new(course).at(pace)
        })
    }

    pub(crate) fn knowns() -> impl Strategy<Value = Known> {
        (any::<u64>(), 1_u32.., any::<u64>()).prop_map(|(node, newest, since)| Known {
            node: NodeId::new(node),
            newest: Level::new(newest).unwrap(),
            since: Deadline::from_nanos(since),
        })
    }

    proptest! {
        #[test]
        fn levels_roundtrip(
            heading in proptest::option::of(headings()),
            known in proptest::collection::vec(knowns(), 0..4),
        ) {
            let known = known.into_iter().map(|known| (known.node, known)).collect();
            let levels = Levels { heading, known };
            let mut out = Vec::new();
            levels.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Levels::decode(&mut reader), Ok(levels.clone()));
            prop_assert_eq!(reader.finish(), Ok(()));
            for node in levels.known.values() {
                prop_assert_eq!(Known::from_record(&node.key(), &node.value()), Ok(*node));
            }
            if let Some(heading) = heading {
                let record = heading.record();
                prop_assert_eq!(Heading::from_record(Some(&record)), Ok(Some(heading)));
            }
        }
    }

    #[test]
    fn nodes_out_of_order_or_twice_do_not_decode() {
        let known = |id| Known::new(NodeId::new(id), Release::OURS, at(0));
        let listed = |nodes: &[u64]| {
            let mut out = vec![0];
            out.extend_from_slice(&u32::try_from(nodes.len()).unwrap().to_le_bytes());
            for id in nodes {
                known(*id).encode(&mut out);
            }
            Levels::decode(&mut Reader::new(&out))
        };
        assert!(listed(&[1, 2]).is_ok());
        assert_eq!(listed(&[2, 1]), Err(DecodeError::Invalid));
        assert_eq!(listed(&[1, 1]), Err(DecodeError::Invalid));
    }

    #[test]
    fn a_heading_follows_only_the_one_before_it() {
        let first = Heading::new(FIRST);
        let raised = first.then(Step::Raise).unwrap();
        let lowered = raised.then(Step::Lower).unwrap();
        let kept = raised.then(Step::Settle).unwrap();
        assert!(first.follows(None));
        assert!(raised.follows(Some(first)));
        assert!(lowered.follows(Some(raised)));
        assert!(kept.follows(Some(raised)));
        assert!(!kept.follows(Some(first)), "it was never tried");
        assert!(!raised.follows(Some(raised)), "recorded already");
        assert!(!kept.follows(Some(lowered)), "it went back meanwhile");
        assert!(first.at(Pace::Held).follows(Some(first)));
        assert_eq!(lowered.pace(), Pace::Held, "it does not go up again alone");
    }

    #[test]
    fn a_level_goes_up_once_every_node_knows_it_and_every_shard_is_on_the_last_course() {
        let first = Heading::new(FIRST);
        let both = nodes(&[1, 2]);
        let shard = ShardId::new(4);
        let on = |course| [(shard, course)];
        let waits = |levels: &Levels, course| levels.lacking(&both, on(course)).unwrap_err();
        let old = levels(first, &[(1, next(), 5), (2, Release::OURS, 9)]);
        assert_eq!(waits(&old, Some(FIRST)), Lacking::Nodes(nodes(&[2])));
        let silent = levels(first, &[(1, next(), 5)]);
        assert_eq!(waits(&silent, Some(FIRST)), Lacking::Nodes(nodes(&[2])));
        let new = levels(
            first,
            &[(1, next(), 5), (2, next(), 9), (3, Release::OURS, 0)],
        );
        let missing = Lacking::Shards([shard].into());
        assert_eq!(waits(&new, None), missing);
        let ready = new.lacking(&both, on(Some(FIRST))).unwrap();
        assert_eq!(ready.raised(), first.then(Step::Raise).unwrap());
        let day = PATIENCE.as_secs();
        assert_eq!(ready.rest(at(9)), Some(PATIENCE));
        assert_eq!(ready.rest(at(8 + day)), Some(Duration::from_secs(1)));
        assert_eq!(ready.rest(at(9 + day)), Some(Duration::ZERO));
        let held = levels(first.at(Pace::Held), &[(1, next(), 5), (2, next(), 9)]);
        let held = held.lacking(&both, on(Some(FIRST))).unwrap();
        assert_eq!(held.rest(at(9 + day)), None);
        let tried = levels(ready.raised(), &[(1, next(), 5), (2, next(), 9)]);
        assert_eq!(waits(&tried, Some(FIRST)), Lacking::Settling);
        let none = Levels::default();
        assert_eq!(waits(&none, Some(FIRST)), Lacking::Course);
    }

    #[test]
    fn a_node_that_starts_again_on_its_release_tells_nothing_new() {
        let known = |release, since| Known::new(NodeId::new(1), release, at(since));
        let told = known(Release::OURS, 5).value();
        assert!(known(Release::OURS, 9).is_told_by(&told));
        assert!(!known(next(), 9).is_told_by(&told));
    }
}
