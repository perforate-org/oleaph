//! What a shard does of a change to an edge, whose ends may lie on two
//! shards.
//!
//! ```text
//! intent = act | share (1 both | 2 leaving | 3 entering)
//!        | from u64 | label u16 | to u64
//! act = 1 link | 2 unlink the least | 3 link carrying value
//!     | 4 unlink one carrying value
//!     | 5 link unless there is one alike
//!     | 6 link carrying value unless there is one alike
//! ```
//!
//! `value` is as [`EdgeValue`]'s module writes it.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use lara_graph::Direction;
use oleaph_codec::{DecodeError, Reader};

use crate::id::{Ends, GlobalVertexId, Vgp};
use crate::read::GraphRead;
use crate::removal::Removal;
use crate::value::EdgeValue;

const LINK: u8 = 1;
const UNLINK: u8 = 2;
const LINK_CARRYING: u8 = 3;
const UNLINK_CARRYING: u8 = 4;
const LINK_ALONE: u8 = 5;
const LINK_ALONE_CARRYING: u8 = 6;

const BOTH: u8 = 1;
const LEAVING: u8 = 2;
const ENTERING: u8 = 3;

/// A change to an edge that a shard means to make, of the ends it holds.
///
/// A shard keeps those it prepared until the transaction is decided, and
/// changes no page of its graph before. Any number of them may stand at
/// one vertex: to add an edge takes no more than that its vertex stays,
/// so edges at a vertex everyone follows do not wait for each other. Only
/// to remove an edge, or to add one that is to have no like
/// ([`Self::alone`]), takes the edge itself
/// ([`EdgeIntents::contends`](crate::EdgeIntents::contends)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeIntent {
    act: Act,
    ends: Ends,
    share: Share,
}

/// What is done to the edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    /// One is added, carrying the value, if any, beside those with the same
    /// ends and label.
    Link(Option<EdgeValue>, Alike),
    /// One is removed.
    Unlink(Pick),
}

/// What an edge that is added makes of one there is with the same ends and
/// label, carrying the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Alike {
    /// It is added beside it.
    Joined,
    /// It is not added.
    Refused,
}

/// Which of the edges with the same ends and label is removed.
///
/// Those of one transaction that name what the edge carries go first, so
/// that none of the others takes the edge from under them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Pick {
    /// One that carries the value.
    Carrying(EdgeValue),
    /// One that carries the least.
    Least,
}

/// Why an edge cannot be changed as is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unfit {
    /// There is none to remove.
    Absent,
    /// There is one like the one to add.
    Present,
}

/// What the edges with the same ends and label carry, each with how many
/// carry it: to change many of them, they are read once.
#[derive(Debug, Default)]
pub(crate) struct Carried(BTreeMap<Option<EdgeValue>, usize>);

impl Carried {
    /// Takes out what the edge that `pick` says carries.
    pub(crate) fn take(&mut self, pick: Pick) -> Result<Option<EdgeValue>, Unfit> {
        let mut entry = match pick {
            Pick::Least => self.0.first_entry().ok_or(Unfit::Absent)?,
            Pick::Carrying(value) => match self.0.entry(Some(value)) {
                Entry::Occupied(entry) => entry,
                Entry::Vacant(_) => return Err(Unfit::Absent),
            },
        };
        let took = *entry.key();
        *entry.get_mut() = entry.get().saturating_sub(1);
        if *entry.get() == 0 {
            let _none_left = entry.remove();
        }
        Ok(took)
    }

    /// Puts in one more that carries `value`, if that is what is to be made
    /// of those `alike`.
    fn put(&mut self, value: Option<EdgeValue>, alike: Alike) -> Result<(), Unfit> {
        let count = self.0.entry(value).or_default();
        if alike == Alike::Refused && *count > 0 {
            return Err(Unfit::Present);
        }
        *count = count.saturating_add(1);
        Ok(())
    }

    /// Does each of `acts` to the edges, one after another.
    pub(crate) fn undergo(mut self, mut acts: impl Iterator<Item = Act>) -> Result<(), Unfit> {
        acts.try_for_each(|act| match act {
            Act::Link(value, alike) => self.put(value, alike),
            Act::Unlink(pick) => self.take(pick).map(drop),
        })
    }
}

impl FromIterator<Option<EdgeValue>> for Carried {
    fn from_iter<I: IntoIterator<Item = Option<EdgeValue>>>(iter: I) -> Self {
        let mut carried = Self::default();
        for value in iter {
            let count = carried.0.entry(value).or_default();
            *count = count.saturating_add(1);
        }
        carried
    }
}

/// Which ends of the edge the shard holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Share {
    /// Both.
    Both,
    /// The one the edge leaves.
    Leaving,
    /// The one it enters.
    Entering,
}

impl EdgeIntent {
    /// Adds the edge `ends`, both of them on one shard.
    #[must_use]
    pub const fn link(ends: Ends) -> Self {
        Self {
            act: Act::Link(None, Alike::Joined),
            ends,
            share: Share::Both,
        }
    }

    /// Adds the edge `ends` carrying `value`, both of them on one shard.
    #[must_use]
    pub const fn link_with_value(ends: Ends, value: EdgeValue) -> Self {
        Self {
            act: Act::Link(Some(value), Alike::Joined),
            ends,
            share: Share::Both,
        }
    }

    /// It, but adding no edge where there is one with the same ends and
    /// label that carries the same: that is refused as
    /// [`Refusal::Present`](crate::Refusal::Present). A removal stays as it
    /// is.
    #[must_use]
    pub const fn alone(self) -> Self {
        match self.act {
            Act::Link(value, _) => Self {
                act: Act::Link(value, Alike::Refused),
                ..self
            },
            Act::Unlink(_) => self,
        }
    }

    /// Removes one edge `ends`, both of them on one shard: one that carries
    /// the least.
    #[must_use]
    pub const fn unlink(ends: Ends) -> Self {
        Self {
            act: Act::Unlink(Pick::Least),
            ends,
            share: Share::Both,
        }
    }

    /// Removes one edge `ends` that carries `value`, both of them on one
    /// shard.
    #[must_use]
    pub const fn unlink_with_value(ends: Ends, value: EdgeValue) -> Self {
        Self {
            act: Act::Unlink(Pick::Carrying(value)),
            ends,
            share: Share::Both,
        }
    }

    /// The part of it for the shard of the vertex the edge leaves, and the
    /// part for the shard of the one it enters, when they are two.
    #[must_use]
    pub const fn halves(self) -> [Self; 2] {
        [
            Self {
                share: Share::Leaving,
                ..self
            },
            Self {
                share: Share::Entering,
                ..self
            },
        ]
    }

    pub(crate) const fn act(&self) -> Act {
        self.act
    }

    /// The edge.
    #[must_use]
    pub const fn ends(&self) -> Ends {
        self.ends
    }

    /// Whether the shard holds the end the edge leaves, and the one it
    /// enters.
    pub(crate) const fn holds(&self) -> [bool; 2] {
        match self.share {
            Share::Both => [true, true],
            Share::Leaving => [true, false],
            Share::Entering => [false, true],
        }
    }

    /// The ends the shard holds.
    pub(crate) fn vertices(&self) -> impl Iterator<Item = GlobalVertexId> + use<> {
        let ends = [self.ends.from(), self.ends.to()];
        let held = ends.into_iter().zip(self.holds());
        held.filter_map(|(vertex, held)| held.then_some(vertex))
    }

    /// The partitions it changes, each once, ascending.
    pub fn vgps(&self) -> impl Iterator<Item = Vgp> + use<> {
        let mut vgps: Vec<Vgp> = self.vertices().map(GlobalVertexId::vgp).collect();
        vgps.sort_unstable();
        vgps.dedup();
        vgps.into_iter()
    }

    /// The edge it changes, and the ends of it held.
    pub(crate) const fn place(&self) -> (Ends, impl Ord + use<>) {
        (self.ends, self.share)
    }

    /// What a part keeps its changes to edges in the order of: the edge, the
    /// ends held, and of those alike the removals first, as [`Pick`] says.
    pub(crate) fn order(&self) -> impl Ord + use<> {
        let pick = self.pick();
        (self.place(), pick.is_none(), pick)
    }

    /// Which edge it removes, if it removes one.
    pub(crate) const fn pick(&self) -> Option<Pick> {
        match self.act {
            Act::Unlink(pick) => Some(pick),
            Act::Link(..) => None,
        }
    }

    /// Whether what it does goes by the edges there are with its ends and
    /// label: one is to be there, or not to be.
    pub(crate) const fn goes_by_edges(&self) -> bool {
        matches!(self.act, Act::Unlink(_) | Act::Link(_, Alike::Refused))
    }

    /// Whether `other` is in its way until it is decided, or it in
    /// `other`'s: both are of one edge, and one removes it, or both add one
    /// carrying the same, of which one is to have no like. Two removals
    /// might take the same last edge; and one that finds no edge cannot
    /// say so while an edge may be on its way.
    pub(crate) fn contends(&self, other: &Self) -> bool {
        let clash = match (self.act, other.act) {
            (Act::Link(mine, _), Act::Link(theirs, _)) => {
                mine == theirs && (self.goes_by_edges() || other.goes_by_edges())
            }
            (Act::Unlink(_), _) | (_, Act::Unlink(_)) => true,
        };
        clash && self.ends == other.ends
    }

    /// Whether `read` may find something else once it is carried out.
    pub(crate) fn changes(&self, read: &GraphRead) -> bool {
        let [leaves, enters] = self.holds();
        let (ends, vertex) = (self.ends, read.vertex());
        let leaves = leaves && Some(ends.from()) == vertex;
        let enters = enters && Some(ends.to()) == vertex;
        match read {
            GraphRead::Neighbors(of) | GraphRead::Edges(of) | GraphRead::Degree(of) => {
                of.label() == ends.label()
                    && match of.direction() {
                        Direction::Outgoing => leaves,
                        Direction::Incoming => enters,
                        Direction::Undirected => false,
                    }
            }
            GraphRead::Between(between) => leaves && *between == ends,
            GraphRead::Incident(..) => leaves || enters,
            GraphRead::Property(..)
            | GraphRead::Properties(_)
            | GraphRead::Labels(_)
            | GraphRead::Room(_) => false,
        }
    }

    /// The part of it for a shard that holds the partitions `holds` says, if
    /// it holds an end.
    pub(crate) fn share(self, holds: impl Fn(Vgp) -> bool) -> Option<Self> {
        let share = match (holds(self.ends.from().vgp()), holds(self.ends.to().vgp())) {
            (true, true) => Share::Both,
            (true, false) => Share::Leaving,
            (false, true) => Share::Entering,
            (false, false) => return None,
        };
        Some(Self { share, ..self })
    }

    /// Whether `removal` is in its way until it is decided, or it in the
    /// removal's: the edge is one of those that go with the vertex.
    pub(crate) fn goes_with(&self, removal: &Removal) -> bool {
        let ends = self.ends;
        [ends.from(), ends.to()].contains(&removal.vertex())
    }

    /// Appends the intent as the module docs write it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self.act {
            Act::Link(None, Alike::Joined) => out.push(LINK),
            Act::Link(None, Alike::Refused) => out.push(LINK_ALONE),
            Act::Link(Some(value), alike) => {
                out.push(match alike {
                    Alike::Joined => LINK_CARRYING,
                    Alike::Refused => LINK_ALONE_CARRYING,
                });
                value.encode(out);
            }
            Act::Unlink(Pick::Least) => out.push(UNLINK),
            Act::Unlink(Pick::Carrying(value)) => {
                out.push(UNLINK_CARRYING);
                value.encode(out);
            }
        }
        out.push(match self.share {
            Share::Both => BOTH,
            Share::Leaving => LEAVING,
            Share::Entering => ENTERING,
        });
        self.ends.encode(out);
    }

    /// Takes one intent off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] for an act or a share this build does not
    /// know, [`DecodeError::Invalid`] for a vertex with a reserved bit
    /// set, and [`DecodeError::Truncated`] when the input ends inside it.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let act = match reader.read::<u8>()? {
            LINK => Act::Link(None, Alike::Joined),
            LINK_CARRYING => Act::Link(Some(EdgeValue::decode(reader)?), Alike::Joined),
            LINK_ALONE => Act::Link(None, Alike::Refused),
            LINK_ALONE_CARRYING => Act::Link(Some(EdgeValue::decode(reader)?), Alike::Refused),
            UNLINK => Act::Unlink(Pick::Least),
            UNLINK_CARRYING => Act::Unlink(Pick::Carrying(EdgeValue::decode(reader)?)),
            other => return Err(DecodeError::Tag(other)),
        };
        let share = match reader.read::<u8>()? {
            BOTH => Share::Both,
            LEAVING => Share::Leaving,
            ENTERING => Share::Entering,
            other => return Err(DecodeError::Tag(other)),
        };
        let ends = Ends::decode(reader)?;
        Ok(Self { act, ends, share })
    }
}
#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId};
    use proptest::prelude::*;

    use super::*;
    use crate::read::Neighbors;
    use crate::value::tests::carried;

    fn ends(from: u32, to: u32) -> Ends {
        let vertex = |vgp| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(4));
        Ends::new(vertex(from), EdgeLabel::new(2), vertex(to))
    }

    fn intents() -> impl Strategy<Value = EdgeIntent> {
        let acts = prop_oneof![
            Just(Act::Unlink(Pick::Least)),
            carried().prop_map(|value| Act::Unlink(Pick::Carrying(value))),
            (proptest::option::of(carried()), any::<bool>()).prop_map(|(value, joined)| {
                Act::Link(
                    value,
                    if joined {
                        Alike::Joined
                    } else {
                        Alike::Refused
                    },
                )
            }),
        ];
        ((0..Vgp::COUNT, 0..Vgp::COUNT), acts, 0..3_u8).prop_map(|((from, to), act, share)| {
            let ends = ends(from, to);
            let whole = match act {
                Act::Unlink(Pick::Least) => EdgeIntent::unlink(ends),
                Act::Unlink(Pick::Carrying(value)) => EdgeIntent::unlink_with_value(ends, value),
                Act::Link(value, alike) => {
                    let link = value.map_or_else(
                        || EdgeIntent::link(ends),
                        |value| EdgeIntent::link_with_value(ends, value),
                    );
                    match alike {
                        Alike::Joined => link,
                        Alike::Refused => link.alone(),
                    }
                }
            };
            assert_eq!(whole.act(), act, "what was asked for");
            let [leaving, entering] = whole.halves();
            match share {
                0 => whole,
                1 => leaving,
                _ => entering,
            }
        })
    }

    proptest! {
        #[test]
        fn an_intent_comes_back_as_it_went(intent in intents()) {
            let mut out = Vec::new();
            intent.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(EdgeIntent::decode(&mut reader), Ok(intent));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_or_fail_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..32)) {
            let _intent = EdgeIntent::decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn each_half_changes_the_partition_of_its_end() {
        let vgps = |intent: EdgeIntent| intent.vgps().map(Vgp::get).collect::<Vec<_>>();
        let whole = EdgeIntent::link(ends(7, 3));
        assert_eq!(vgps(whole), [3, 7], "ascending");
        let [leaving, entering] = whole.halves();
        assert_eq!((vgps(leaving), vgps(entering)), (vec![7], vec![3]));
        assert_eq!(vgps(EdgeIntent::unlink(ends(5, 5))), [5], "once");
    }

    #[test]
    fn an_edge_changes_what_is_read_at_the_ends_held() {
        let whole = EdgeIntent::link(ends(1, 2));
        let [leaving, entering] = whole.halves();
        let (from, to) = (whole.ends().from(), whole.ends().to());
        let along = |vertex, direction| {
            GraphRead::Neighbors(Neighbors::new(vertex, EdgeLabel::new(2), direction))
        };
        let reads = [
            along(from, Direction::Outgoing),
            along(to, Direction::Outgoing),
            along(from, Direction::Incoming),
            along(to, Direction::Incoming),
            GraphRead::Incident(from, 9),
            GraphRead::Incident(to, 9),
            GraphRead::Between(whole.ends()),
        ];
        let changed = |intent: EdgeIntent| reads.map(|read| intent.changes(&read));
        let leaves = [true, false, false, false, true, false, true];
        let enters = [false, false, false, true, false, true, false];
        assert_eq!(changed(leaving), leaves);
        assert_eq!(changed(entering), enters);
        let either = [true, false, false, true, true, true, true];
        assert_eq!(changed(whole), either);
    }

    #[test]
    fn only_removals_of_an_edge_contend_for_it() {
        let (link, unlink) = (EdgeIntent::link(ends(1, 2)), EdgeIntent::unlink(ends(1, 2)));
        assert!(!link.contends(&link), "edges added side by side");
        assert!(link.contends(&unlink), "one on its way");
        assert!(unlink.contends(&link), "either way");
        assert!(unlink.contends(&unlink), "perhaps the last");
        let elsewhere = EdgeIntent::unlink(ends(2, 1));
        assert!(!unlink.contends(&elsewhere), "another edge");
    }

    #[test]
    fn an_edge_that_is_to_have_no_like_contends_with_those_alike() {
        let with =
            |ends, value: u64| EdgeIntent::link_with_value(ends, EdgeValue::of(&value).unwrap());
        let (one, alone) = (with(ends(1, 2), 7), with(ends(1, 2), 7).alone());
        assert!(!one.contends(&one), "side by side");
        assert!(alone.contends(&one) && one.contends(&alone) && alone.contends(&alone));
        let others = [
            with(ends(1, 2), 8).alone(),
            with(ends(2, 1), 7).alone(),
            EdgeIntent::link(ends(1, 2)).alone(),
        ];
        for other in others {
            assert!(
                !alone.contends(&other) && !other.contends(&alone),
                "{other:?}"
            );
        }
        assert!(alone.contends(&EdgeIntent::unlink(ends(1, 2))), "a removal");
        let unlink = EdgeIntent::unlink(ends(1, 2));
        assert_eq!(unlink.alone(), unlink, "adds none");
    }

    #[test]
    fn unknown_tags_are_refused() {
        for bytes in [[9, BOTH], [LINK, 9]] {
            let intent = EdgeIntent::decode(&mut Reader::new(&bytes));
            assert_eq!(intent, Err(DecodeError::Tag(9)));
        }
    }
}
