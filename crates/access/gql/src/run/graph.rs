//! What a query runs over.

use std::error::Error;
use std::future::{Future, ready};

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql::postgres::Drawn;
use leaph_gql::value::uuid::Uuid;
use oleaph_codec::Order;
use oleaph_data::{Beside, edge_record_key};
use oleaph_graph::{Ask, Ends, GlobalVertexId, Refusal, Vgp};

use crate::catalog::bond::{Bond, Numbered, node_of};
use crate::catalog::index::entry::Stretch;
use crate::catalog::mark::Mark;
use crate::catalog::numbers::as_named;
use crate::catalog::table::preset::{Sequence, Uuids};
use crate::run::Broken;

/// The place of a record, which keeps the properties of a vertex or an edge:
/// a key beside a vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RecordOf {
    beside: GlobalVertexId,
    /// Of an edge that leaves the vertex, its label, as queries know it, and
    /// the number it carries.
    edge: Option<(EdgeLabel, u64)>,
}

impl RecordOf {
    /// That of `vertex`.
    #[must_use]
    pub const fn vertex(vertex: GlobalVertexId) -> Self {
        Self {
            beside: vertex,
            edge: None,
        }
    }

    /// That of the edge `ends` that carries `number`.
    #[must_use]
    pub const fn edge(ends: Ends, number: u64) -> Self {
        Self {
            beside: ends.from(),
            edge: Some((as_named(ends.label()), number)),
        }
    }

    /// Where the properties of `edge` are, unless it has none or has them with
    /// it.
    #[must_use]
    pub const fn of(edge: &Bond) -> Option<Self> {
        if let Bond::Numbered(Numbered { ends, number }) = edge {
            Some(Self::edge(*ends, *number))
        } else {
            None
        }
    }

    /// The vertex it is beside, as its bits, and the number of the edge it is
    /// of, if it is an edge's.
    #[must_use]
    pub const fn parts(&self) -> (u64, Option<u64>) {
        let number = match self.edge {
            Some((_, number)) => Some(number),
            None => None,
        };
        (self.beside.to_bits(), number)
    }

    /// The vertex it is beside.
    pub(crate) const fn beside(&self) -> GlobalVertexId {
        self.beside
    }

    /// The label of the edge it is of, if it is an edge's.
    pub(crate) fn edge_label(&self) -> Option<EdgeLabel> {
        self.edge.map(|(label, _)| label)
    }

    /// The partition it is beside.
    #[must_use]
    pub const fn vgp(&self) -> Vgp {
        self.beside.vgp()
    }

    /// The key that keeps it.
    #[must_use]
    pub fn key(&self) -> Vec<u8> {
        Self::key_beside(self.beside, self.edge.map(|(_, number)| number))
    }

    /// The key that keeps the record of `vertex`, or of the edge that leaves
    /// it and carries `edge`.
    #[must_use]
    pub fn key_beside(vertex: GlobalVertexId, edge: Option<u64>) -> Vec<u8> {
        let node = node_of(vertex);
        edge.map_or_else(
            || Beside::records().key(node),
            |number| edge_record_key(node, number),
        )
    }
}

/// What each of several reads finds, or why the graph refused it.
type Finds<A> = Vec<Result<<A as Ask>::Found, Refusal>>;

/// What a graph has of its indexes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "a graph says both")]
pub struct Listing {
    /// What [`Mark::read_key`] holds: which indexes there are to go by.
    pub mark: Mark,
    /// The entries in each stretch that was asked for, their keys and what
    /// they keep, in key order.
    pub entries: Vec<Vec<(Vec<u8>, Vec<u8>)>>,
}

/// A page of the entries that an index has beside the vertices of a
/// partition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "it says all that tells it")]
pub struct Page {
    /// The partition.
    pub partition: Vgp,
    /// Where they lie, all of it in the partition's slot.
    pub stretch: Stretch,
    /// From which end on.
    pub order: Order,
    /// How many there are at most.
    pub most: u32,
}

impl Page {
    /// No entry of `partition`: whoever asks for it learns of the mark.
    pub(crate) fn nothing(partition: Vgp) -> Self {
        Self {
            partition,
            stretch: Stretch::default(),
            order: Order::Ascending,
            most: 0,
        }
    }
}

/// What a graph has where a [`Page`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "a graph says both")]
pub struct Paged {
    /// What [`Mark::key`] of the partition holds.
    pub mark: Mark,
    /// The entries, their keys and what they keep, in the order that was
    /// asked for. Fewer than asked for are all there are.
    pub entries: Vec<(Vec<u8>, Vec<u8>)>,
}

/// How long it takes to hear from a graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "either it is here or it is not")]
pub enum Distance {
    /// Next to nothing: it is here, and what is read costs more than the ask.
    Near,
    /// A trip: what may be wanted is asked for at once.
    Far,
}

/// A graph as of one moment, and the keys beside it, however they are
/// read.
///
/// Every read of one query is of the same moment, or its answer is of none.
pub trait Graph: Sync {
    /// Why nothing could be read.
    type Error: Error + Send;

    /// How far it is.
    const DISTANCE: Distance = Distance::Far;

    /// Whether what is in `vgp` can be read here, as far as that is told
    /// without a look: a read says so in any case.
    fn has(&self, _vgp: Vgp) -> bool {
        true
    }

    /// What each of `asks` finds, in their order.
    fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> impl Future<Output = Result<Finds<A>, Self::Error>> + Send;

    /// What each of `records` holds, in their order.
    fn records(
        &self,
        records: &[RecordOf],
    ) -> impl Future<Output = Result<Vec<Option<Vec<u8>>>, Self::Error>> + Send;

    /// The vertices, ascending: those that carry `label`, or all of them
    /// without one.
    fn vertices(
        &self,
        label: Option<NodeLabel>,
    ) -> impl Future<Output = Result<Vec<GlobalVertexId>, Self::Error>> + Send;

    /// What it has of its indexes in each of `stretches`, in their order.
    fn listing(
        &self,
        stretches: &[Stretch],
    ) -> impl Future<Output = Result<Listing, Self::Error>> + Send;

    /// What it has where each of `pages` is, in their order.
    fn paged(&self, pages: &[Page])
    -> impl Future<Output = Result<Vec<Paged>, Self::Error>> + Send;

    /// The next `count` numbers of `sequence`, ascending, which nobody else
    /// gets. One that nothing is written to keeps none, so any will do.
    fn numbers(
        &self,
        _sequence: Sequence,
        count: usize,
    ) -> impl Future<Output = Result<Vec<i64>, Self::Error>> + Send {
        ready(Ok((1..).take(count).collect()))
    }

    /// `count` new ones of `uuids`, which nobody else has; none from one that has nothing
    /// random to make them of.
    ///
    /// # Errors
    ///
    /// Nothing random is to be had.
    fn uuids(&self, _uuids: Uuids, _count: usize) -> Result<Vec<Uuid>, Self::Error> {
        Ok(vec![])
    }
}

/// `count` values of `drawn`, by what `graph` has that is random.
pub(super) fn drawn<G: Graph>(
    graph: &G,
    drawn: Drawn,
    count: usize,
) -> Result<Vec<Value>, Broken<G::Error>> {
    let uuids = match drawn {
        Drawn::RandomUuid | Drawn::Random => Uuids::Random,
        Drawn::TimelyUuid => Uuids::Timely,
    };
    let made = graph.uuids(uuids, count).map_err(Broken::Unread)?;
    if made.len() != count {
        return Err(Broken::Certain);
    }
    let made = made.into_iter();
    Ok(match drawn {
        Drawn::RandomUuid | Drawn::TimelyUuid => made.map(Value::Uuid).collect(),
        Drawn::Random => made.map(|uuid| Value::Float64(fraction(uuid))).collect(),
    })
}

/// A number from 0 up to 1, without 1, by the random bits of `uuid`.
#[expect(
    clippy::float_arithmetic,
    reason = "a number from 1 up to 2 less 1 is not rounded"
)]
fn fraction(uuid: Uuid) -> f64 {
    /// The digits of a number, without what tells its size.
    const DIGITS: u64 = 0x000f_ffff_ffff_ffff;
    let [_, _, _, _, _, _, _, _, last @ ..] = uuid.into_bytes();
    // The last bits of a UUID of version 4 are random. These are of a number from 1 up to 2.
    let digits = u64::from_be_bytes(last) & DIGITS;
    f64::from_bits(1_f64.to_bits().wrapping_add(digits)) - 1.0
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId as Number};
    use oleaph_data::{Beside, NodeId, edge_record_key};
    use oleaph_graph::{Ends, GlobalVertexId, Vgp};

    use leaph_gql::value::uuid::Uuid;

    use super::{RecordOf, fraction};

    #[test]
    fn a_fraction_is_of_the_random_bits_and_below_one() {
        let of = |last: [u8; 7]| {
            let mut bytes = [0xff; 16];
            bytes[9..].copy_from_slice(&last);
            fraction(Uuid::from_bytes(bytes)).to_bits()
        };
        assert_eq!(of([0xf0, 0, 0, 0, 0, 0, 0]), 0.0_f64.to_bits());
        assert_eq!(of([0x08, 0, 0, 0, 0, 0, 0]), 0.5_f64.to_bits());
        assert_eq!(of([0, 0, 0, 0, 0, 0, 1]), f64::EPSILON.to_bits());
        assert_eq!(of([0xff; 7]), (1.0 - f64::EPSILON).to_bits());
    }

    #[test]
    fn a_record_is_where_its_node_keeps_one() {
        let vertex = GlobalVertexId::new(Vgp::new(0x0301), Number::new(0x0705_0402));
        let node = NodeId::new(0x0301, 0x0705_0402);
        let own = RecordOf::vertex(vertex);
        assert_eq!(own.key(), Beside::records().key(node));
        let ends = Ends::new(vertex, EdgeLabel::new(0x8001), vertex);
        let edge = RecordOf::edge(ends, 9);
        assert_eq!(edge.key(), edge_record_key(node, 9));
        assert_eq!([own.vgp(), edge.vgp()], [vertex.vgp(); 2]);
        assert_eq!(own.parts(), (vertex.to_bits(), None));
        assert_eq!(edge.parts(), (vertex.to_bits(), Some(9)));
    }
}
