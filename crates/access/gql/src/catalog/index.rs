//! Indexes: which vertices of a label have which value under a property.
//!
//! The entries of an index are keys of the namespace, in the order of their
//! values, wherever that is: not beside the vertices they tell of, so that
//! one look finds all that have a value. They change in the transaction
//! that changes the vertex.
//!
//! Nobody is told when the catalog says of an index that it is to be kept,
//! or no more. Each partition keeps a mark beside its vertices instead, the
//! version of the newest [`Indexes`] that anyone changed them by, which a
//! transaction that changes one reads and raises. `specs/indexes` has the
//! rules, and checks that an index is trusted only while it is whole.

pub(crate) mod entry;

use std::collections::BTreeMap;
use std::fmt;

use lara_graph::NodeLabel;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_data::{PropertyId, Record, index_mark_key};
use oleaph_graph::{GlobalVertexId, Vgp};

use self::entry::{Place, Seen, Unordered, Upkeep};
use super::name::Name;

/// The number of an index: none has it again, for the entries of one that
/// is gone may still be there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IndexId(u32);

impl fmt::Display for IndexId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// How many vertices an index lets have one value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Sharing {
    /// As many as there are.
    Many,
    /// One.
    One,
}

/// How far an index has come, the first first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "the spec has no other")]
pub enum Phase {
    /// Writers keep it, and what was there before is being added.
    Building,
    /// Queries read it as well.
    Ready,
    /// Queries read it no more. Writers keep it still, for the readers that
    /// do not know better.
    Leaving,
    /// Writers do not keep it either, and its entries go.
    Gone,
}

impl Phase {
    /// Whether whoever changes a vertex changes its entry.
    #[must_use]
    pub const fn is_kept(self) -> bool {
        match self {
            Self::Building | Self::Ready | Self::Leaving => true,
            Self::Gone => false,
        }
    }

    /// Whether an index goes from here to `next`.
    const fn leads_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Building, Self::Ready | Self::Leaving)
                | (Self::Ready, Self::Leaving)
                | (Self::Leaving, Self::Gone)
        )
    }

    const fn tag(self) -> u8 {
        match self {
            Self::Building => 0,
            Self::Ready => 1,
            Self::Leaving => 2,
            Self::Gone => 3,
        }
    }

    const fn of(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Building),
            1 => Some(Self::Ready),
            2 => Some(Self::Leaving),
            3 => Some(Self::Gone),
            _ => None,
        }
    }
}

/// An index of the vertices that carry a label by what they have under a
/// property. One that has nothing there is not in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    name: Name,
    label: NodeLabel,
    property: PropertyId,
    sharing: Sharing,
    phase: Phase,
    /// The version of the [`Indexes`] that first had it at its phase.
    since: u64,
}

impl Index {
    /// What it is called.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// The label of its vertices.
    #[must_use]
    pub const fn label(&self) -> NodeLabel {
        self.label
    }

    /// The property it orders them by.
    #[must_use]
    pub const fn property(&self) -> PropertyId {
        self.property
    }

    /// How many may have one value.
    #[must_use]
    pub const fn sharing(&self) -> Sharing {
        self.sharing
    }

    /// How far it has come.
    #[must_use]
    pub const fn phase(&self) -> Phase {
        self.phase
    }

    /// Whether whoever last changed a partition marked `mark` knew how far
    /// it has come. The next phase begins once that is so of them all.
    #[must_use]
    pub const fn is_known_by(&self, mark: Mark) -> bool {
        self.since <= mark.0
    }

    /// The vertex that its entry at `key`, which keeps `value`, tells of.
    #[must_use]
    pub fn vertex(&self, key: &[u8], value: &[u8]) -> Option<GlobalVertexId> {
        entry::vertex(self.sharing, key, value)
    }

    /// What a vertex that carries `labels` and keeps `record` has for it.
    fn value_of<'r>(&self, labels: &[NodeLabel], record: &'r Record) -> Option<&'r [u8]> {
        let carries = labels.contains(&self.label);
        carries.then(|| record.get(self.property)).flatten()
    }
}

/// The version of the newest [`Indexes`] that the vertices of a partition
/// were changed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Mark(u64);

impl Mark {
    /// The mark a partition keeps as `bytes`; that of none when it keeps
    /// nothing.
    ///
    /// # Errors
    ///
    /// [`DecodeError`] when `bytes` are no mark.
    pub fn decode(bytes: Option<&[u8]>) -> Result<Self, DecodeError> {
        let Some(bytes) = bytes else {
            return Ok(Self::default());
        };
        let mut reader = Reader::new(bytes);
        let version = reader.read()?;
        reader.finish()?;
        Ok(Self(version))
    }

    /// The key that `partition` keeps it under.
    #[must_use]
    pub fn key(partition: Vgp) -> Vec<u8> {
        index_mark_key(partition.get())
    }

    /// Its bytes.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        self.0.to_le_bytes().to_vec()
    }
}

/// Why the indexes do not change. They are as they were.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unindexed {
    /// Another index has the name.
    #[error("there is an index called {0}")]
    Named(Name),
    /// Another index is of the same label and property.
    #[error("the index {0} is of the same label and property")]
    Alike(Name),
    /// The program that numbers the label itself puts it on vertices
    /// without a word to any index.
    #[error("the label {0} is one that a program numbered: its vertices are not indexed")]
    Foreign(u16),
    /// There is no such index.
    #[error("there is no index {0}")]
    Missing(IndexId),
    /// No index has that name.
    #[error("there is no index called {0}")]
    Unknown(Name),
    /// It has not come that far, or further already.
    #[error("the index {0} is not at the phase before that")]
    Untimely(Name),
    /// Every number there is to give is given.
    #[error("every number of an index is taken")]
    Full,
}

/// The indexes of a graph, those on their way in and out among them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Indexes {
    /// How many changes made them.
    version: u64,
    /// The number of the next.
    next: u32,
    held: BTreeMap<IndexId, Index>,
}

impl Indexes {
    /// The mark of a partition whose vertices are changed by these.
    #[must_use]
    pub const fn mark(&self) -> Mark {
        Mark(self.version)
    }

    /// Whether they may change a vertex of a partition marked `mark`: there
    /// may be an index that they do not know of otherwise.
    #[must_use]
    pub const fn may_change(&self, mark: Mark) -> bool {
        mark.0 <= self.version
    }

    /// Whether `index` holds every vertex it is of, where a partition, any
    /// one, is marked `mark`.
    #[must_use]
    pub fn may_read(&self, index: &Index, mark: Mark) -> bool {
        index.phase == Phase::Ready && index.is_known_by(mark) && self.may_change(mark)
    }

    /// Each index, by its number.
    pub fn iter(&self) -> impl Iterator<Item = (IndexId, &Index)> {
        self.held.iter().map(|(id, index)| (*id, index))
    }

    /// Index `id`.
    #[must_use]
    pub fn get(&self, id: IndexId) -> Option<&Index> {
        self.held.get(&id)
    }

    /// The index called `name`.
    #[must_use]
    pub fn named(&self, name: &Name) -> Option<(IndexId, &Index)> {
        self.iter().find(|(_, index)| index.name == *name)
    }

    /// The index that tells which vertices of `label` have a value under
    /// `property`, if queries read it.
    #[must_use]
    pub fn of(&self, label: NodeLabel, property: PropertyId) -> Option<(IndexId, &Index)> {
        self.iter().find(|(_, index)| {
            index.phase == Phase::Ready && index.label == label && index.property == property
        })
    }

    /// Those among them whose entries writers keep.
    pub(crate) fn kept(&self) -> Self {
        let mut kept = self.clone();
        kept.held.retain(|_, index| index.phase.is_kept());
        kept
    }

    /// Whether whoever changes a vertex is to know all of it, to keep the
    /// entries of some index.
    pub(crate) fn are_kept(&self) -> bool {
        self.held.values().any(|index| index.phase.is_kept())
    }

    /// How the entries of a vertex change that was `before` and is `after`;
    /// `None` where it is not there.
    ///
    /// # Errors
    ///
    /// [`Unordered`] when it is to have a value that an index cannot tell
    /// of.
    pub fn upkeep(
        &self,
        before: Option<Seen<'_>>,
        after: Option<Seen<'_>>,
    ) -> Result<Upkeep, Unordered> {
        let mut upkeep = Upkeep::default();
        for (id, index) in self.iter().filter(|(_, index)| index.phase.is_kept()) {
            let [was, is] = [before, after]
                .map(|seen| seen.and_then(|(labels, record)| index.value_of(labels, record)));
            if was == is {
                continue;
            }
            let place = |kept| Place::of(id, index.sharing, kept);
            // A value that no index can tell of has no entry to lose.
            let was = was.and_then(|was| place(was).ok().flatten());
            let is = is.map(place).transpose()?.flatten();
            // 1 and 1.0 are kept as different bytes, and are one value.
            if was != is {
                upkeep.lost.extend(was);
                upkeep.gained.extend(is);
            }
        }
        Ok(upkeep)
    }

    /// Where index `id` has a vertex that is `seen`; `None` where it does
    /// not.
    pub(crate) fn place(&self, id: IndexId, seen: Seen<'_>) -> Result<Option<Place>, Unordered> {
        let Some(index) = self.held.get(&id) else {
            return Ok(None);
        };
        let kept = index.value_of(seen.0, seen.1);
        let place = kept.map(|kept| Place::of(id, index.sharing, kept));
        Ok(place.transpose()?.flatten())
    }

    /// These and an index `name` of the vertices of `label` by `property`,
    /// which is to be built.
    pub(crate) fn with(
        &self,
        name: &Name,
        (label, property): (NodeLabel, PropertyId),
        sharing: Sharing,
    ) -> Result<(Self, IndexId), Unindexed> {
        for index in self.held.values() {
            if index.name == *name {
                return Err(Unindexed::Named(name.clone()));
            }
            // One that goes is no reason not to have another.
            let stays = index.phase < Phase::Leaving;
            if stays && (index.label, index.property) == (label, property) {
                return Err(Unindexed::Alike(index.name.clone()));
            }
        }
        let id = IndexId(self.next);
        let mut with = self.clone();
        with.next = self.next.checked_add(1).ok_or(Unindexed::Full)?;
        with.version = self.after();
        let index = Index {
            name: name.clone(),
            label,
            property,
            sharing,
            phase: Phase::Building,
            since: with.version,
        };
        let _none = with.held.insert(id, index);
        Ok((with, id))
    }

    /// These with index `id` at `phase`, the next of its own.
    pub(crate) fn advanced(&self, id: IndexId, phase: Phase) -> Result<Self, Unindexed> {
        let mut next = self.clone();
        let index = next.held.get_mut(&id).ok_or(Unindexed::Missing(id))?;
        if !index.phase.leads_to(phase) {
            return Err(Unindexed::Untimely(index.name.clone()));
        }
        next.version = self.after();
        index.phase = phase;
        index.since = next.version;
        Ok(next)
    }

    /// These without index `id`, which is gone and has no entry left.
    pub(crate) fn without(&self, id: IndexId) -> Result<Self, Unindexed> {
        let mut next = self.clone();
        let index = next.held.remove(&id).ok_or(Unindexed::Missing(id))?;
        if index.phase != Phase::Gone {
            return Err(Unindexed::Untimely(index.name));
        }
        next.version = self.after();
        Ok(next)
    }

    /// The version after this: one a change, of which there are fewer than
    /// 2^35, eight for each index.
    const fn after(&self) -> u64 {
        self.version.saturating_add(1)
    }

    /// Appends `version u64 | next u32 | count u32 | (id u32 | name |
    /// label u16 | property u16 | sharing u8 | phase u8 | since u64) *
    /// count`, the numbers ascending.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        let count = u32::try_from(self.held.len()).map_err(std::io::Error::other)?;
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&self.next.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        for (id, index) in self.iter() {
            out.extend_from_slice(&id.0.to_le_bytes());
            put_bytes(out, index.name.as_str().as_bytes())?;
            out.extend_from_slice(&index.label.id().to_le_bytes());
            out.extend_from_slice(&index.property.get().to_le_bytes());
            out.push(match index.sharing {
                Sharing::Many => 0,
                Sharing::One => 1,
            });
            out.push(index.phase.tag());
            out.extend_from_slice(&index.since.to_le_bytes());
        }
        Ok(())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut indexes = Self {
            version: reader.read()?,
            next: reader.read()?,
            held: BTreeMap::new(),
        };
        for _ in 0..reader.read::<u32>()? {
            let id = IndexId(reader.read()?);
            let name = std::str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
            let index = Index {
                name: Name::new(name).map_err(|_| DecodeError::Invalid)?,
                label: NodeLabel::new(reader.read()?),
                property: PropertyId::new(reader.read()?),
                sharing: match reader.read::<u8>()? {
                    0 => Sharing::Many,
                    1 => Sharing::One,
                    _ => return Err(DecodeError::Invalid),
                },
                phase: Phase::of(reader.read()?).ok_or(DecodeError::Invalid)?,
                since: reader.read()?,
            };
            let last = indexes.held.last_key_value();
            let ascends = last.is_none_or(|(last, _)| *last < id);
            let was = id.0 < indexes.next && index.since <= indexes.version;
            if !ascends || !was || indexes.named(&index.name).is_some() {
                return Err(DecodeError::Invalid);
            }
            let _none = indexes.held.insert(id, index);
        }
        Ok(indexes)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeLabel;
    use leaph_gql::Value;
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_data::{PropertyId, Record, index_mark_key};
    use oleaph_graph::Vgp;
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::{IndexId, Indexes, Mark, Name, Phase, Seen, Sharing, Unindexed};

    const OF: (NodeLabel, PropertyId) = (NodeLabel::new(0x8000), PropertyId::new(0x8001));

    fn name(text: &str) -> Name {
        Name::new(text).unwrap()
    }

    fn encoded(indexes: &Indexes) -> Vec<u8> {
        let mut out = Vec::new();
        indexes.encode(&mut out).unwrap();
        out
    }

    fn decoded(bytes: &[u8]) -> Result<Indexes, DecodeError> {
        let mut reader = Reader::new(bytes);
        let indexes = Indexes::decode(&mut reader)?;
        reader.finish()?;
        Ok(indexes)
    }

    /// The indexes with one, and those of each phase it comes to.
    fn life() -> (IndexId, [Indexes; 5]) {
        let (building, id) = Indexes::default()
            .with(&name("i"), OF, Sharing::Many)
            .unwrap();
        let ready = building.advanced(id, Phase::Ready).unwrap();
        let leaving = ready.advanced(id, Phase::Leaving).unwrap();
        let gone = leaving.advanced(id, Phase::Gone).unwrap();
        let last = gone.without(id).unwrap();
        (id, [building, ready, leaving, gone, last])
    }

    #[test]
    fn an_index_goes_through_its_phases_in_turn() {
        let (id, life) = life();
        let untimely = Err(Unindexed::Untimely(name("i")));
        let phases = [Phase::Building, Phase::Ready, Phase::Leaving, Phase::Gone];
        for (at, phase) in life.iter().zip(phases) {
            assert_eq!(at.get(id).unwrap().phase(), phase);
            let to = phases.map(|next| at.advanced(id, next).is_ok());
            let expected = match phase {
                Phase::Building => [false, true, true, false],
                Phase::Ready => [false, false, true, false],
                Phase::Leaving => [false, false, false, true],
                Phase::Gone => [false; 4],
            };
            assert_eq!(to, expected, "from {phase:?}");
            assert_eq!(at.without(id).is_ok(), phase == Phase::Gone);
            assert_eq!(at.advanced(id, phase), untimely, "it is there");
            assert_eq!(phase.is_kept(), phase != Phase::Gone);
            assert_eq!(at.are_kept(), phase != Phase::Gone);
            let kept = at.kept();
            assert_eq!(kept.mark(), at.mark());
            assert_eq!(kept.get(id).is_some(), phase != Phase::Gone);
        }
        let [.., last] = &life;
        assert_eq!(last.iter().count(), 0);
        let missing = Err(Unindexed::Missing(id));
        assert_eq!(last.advanced(id, Phase::Ready), missing);
        assert_eq!(last.without(id), missing);
        let (again, other) = last.with(&name("i"), OF, Sharing::One).unwrap();
        assert_ne!(other, id, "a number is given once");
        assert_eq!(again.named(&name("i")).unwrap().0, other);
        assert_eq!([id, other].map(|id| id.to_string()), ["0", "1"]);
    }

    #[test]
    fn the_mark_of_a_partition_is_beside_its_vertices() {
        let keys = [0, 7].map(|partition| Mark::key(Vgp::new(partition)));
        assert_eq!(keys, [0, 7].map(index_mark_key));
    }

    #[test]
    fn a_vertex_that_is_new_to_an_index_gains_its_place_there() {
        let (id, [building, .., gone, last]) = life();
        let value = Value::Int64(5).to_binary_bytes().unwrap();
        let record = Record::of([(OF.1, value)]).unwrap();
        let labels = [OF.0];
        let seen: Seen<'_> = (&labels, &record);
        let place = building.place(id, seen).unwrap().unwrap();
        let upkeep = |by: &Indexes| by.upkeep(None, Some(seen)).unwrap();
        assert_eq!(upkeep(&building).gained, [place]);
        assert!(upkeep(&gone).is_empty());
        let elsewhere = building.place(id, (&[], &record));
        assert_eq!(elsewhere.unwrap(), None, "without the label");
        assert_eq!(last.place(id, seen).unwrap(), None);
    }

    /// The rules of `specs/indexes`, with another index that comes later.
    #[test]
    fn an_index_is_read_where_the_partition_and_the_reader_know_it_is_ready() {
        let (id, [building, ready, leaving, ..]) = life();
        let more = (OF.0, PropertyId::new(0x8002));
        let (other, _) = ready.with(&name("j"), more, Sharing::Many).unwrap();
        let may_read = |by: &Indexes, at: &Indexes| {
            let index = by.get(id).unwrap();
            by.may_read(index, at.mark())
        };
        assert!(may_read(&ready, &ready));
        assert!(may_read(&other, &ready), "nothing is new of this one");
        assert!(!may_read(&ready, &building), "it may be building there");
        assert!(!may_read(&ready, &other), "the reader's are old");
        assert!(!may_read(&ready, &leaving));
        assert!(!may_read(&leaving, &leaving));
        assert!(!may_read(&building, &building));
        let changes = [&building, &ready].map(|by| by.may_change(ready.mark()));
        assert_eq!(changes, [false, true]);
        assert!(ready.may_change(building.mark()), "it marks it anew");
        let index = leaving.get(id).unwrap();
        let known = [&ready, &leaving].map(|at| index.is_known_by(at.mark()));
        assert_eq!(known, [false, true]);
        assert!(ready.of(OF.0, OF.1).is_some());
        for (label, property) in [more, (NodeLabel::new(0x8009), OF.1)] {
            assert!(ready.of(label, property).is_none(), "of no such index");
        }
        for not_read in [&building, &leaving] {
            assert!(not_read.of(OF.0, OF.1).is_none());
        }
    }

    #[test]
    fn no_two_indexes_are_called_or_are_the_same() {
        let (_, [building, ready, leaving, ..]) = life();
        let other = (OF.0, PropertyId::new(1));
        let named = Err(Unindexed::Named(name("i")));
        assert_eq!(building.with(&name("i"), other, Sharing::Many), named);
        let alike = Err(Unindexed::Alike(name("i")));
        for at in [&building, &ready] {
            assert_eq!(at.with(&name("j"), OF, Sharing::One), alike);
        }
        assert!(leaving.with(&name("j"), OF, Sharing::One).is_ok());
        assert!(ready.with(&name("j"), other, Sharing::One).is_ok());
        let full = Indexes {
            next: u32::MAX,
            ..Indexes::default()
        };
        assert_eq!(
            full.with(&name("i"), OF, Sharing::One),
            Err(Unindexed::Full)
        );
    }

    #[test]
    fn a_mark_is_kept_as_bytes() {
        let (_, [.., last]) = life();
        let mark = last.mark();
        assert_eq!(Mark::decode(Some(&mark.encode())), Ok(mark));
        assert_eq!(Mark::decode(None), Ok(Indexes::default().mark()));
        assert!(Mark::decode(Some(&[1])).is_err());
        assert!(Mark::decode(Some(&[0; 9])).is_err());
    }

    /// Something to do to some indexes: to have another, or one go on.
    fn change() -> impl Strategy<Value = (u8, u16, u32)> {
        (0..7_u8, 0..3_u16, 0..4_u32)
    }

    proptest! {
        #[test]
        fn indexes_are_kept_as_bytes(changes in vec(change(), 0..24)) {
            let mut indexes = Indexes::default();
            for (what, of, id) in changes {
                let id = IndexId(id);
                let next = match what {
                    0 | 1 => {
                        let sharing = [Sharing::Many, Sharing::One][usize::from(what)];
                        let of = (OF.0, PropertyId::new(of));
                        let name = name(&format!("i{id}"));
                        indexes.with(&name, of, sharing).map(|(next, _)| next)
                    }
                    2 => indexes.advanced(id, Phase::Ready),
                    3 => indexes.advanced(id, Phase::Leaving),
                    4 => indexes.advanced(id, Phase::Gone),
                    _ => indexes.without(id),
                };
                if let Ok(next) = next {
                    prop_assert!(next.mark() > indexes.mark());
                    indexes = next;
                }
                let bytes = encoded(&indexes);
                prop_assert_eq!(decoded(&bytes), Ok(indexes.clone()));
                for end in 0..bytes.len() {
                    prop_assert!(decoded(&bytes[..end]).is_err());
                }
            }
        }
    }

    #[test]
    fn what_indexes_cannot_be_does_not_decode() {
        let (id, [building, ready, ..]) = life();
        let more = (OF.0, PropertyId::new(1));
        let (two, second) = ready.with(&name("j"), more, Sharing::Many).unwrap();
        let broken = |change: &dyn Fn(&mut Indexes)| {
            let mut broken = two.clone();
            change(&mut broken);
            decoded(&encoded(&broken))
        };
        assert_eq!(broken(&|_| {}), Ok(two.clone()));
        let invalid = Err(DecodeError::Invalid);
        let late = |at: &mut Indexes| at.held.get_mut(&id).unwrap().since = 99;
        assert_eq!(broken(&late), invalid);
        assert_eq!(broken(&|at| at.next = second.0), invalid);
        let alike = |at: &mut Indexes| at.held.get_mut(&id).unwrap().name = name("j");
        assert_eq!(broken(&alike), invalid);
        // The bytes of one index, after the 16 of what all have.
        let bytes = encoded(&building);
        let (head, one) = bytes.split_at(16);
        let mut other = one.to_vec();
        other[8] = b'j';
        let mut twice = [head, one, one].concat();
        twice[12] = 2;
        assert_eq!(decoded(&twice), invalid);
        let mut same = [head, one, &other].concat();
        same[12] = 2;
        assert_eq!(decoded(&same), invalid, "a number twice");
        same[16 + one.len()] = 1;
        same[8] = 2;
        assert!(decoded(&same).is_ok(), "but for that");
        let phase = bytes.len() - 9;
        for place in [phase, phase - 1] {
            let mut unknown = bytes.clone();
            unknown[place] = 9;
            assert_eq!(decoded(&unknown), invalid);
        }
    }
}
