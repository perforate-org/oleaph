//! What a query runs over.

mod bulletin;

use std::error::Error;
use std::future::{Future, ready};
use std::io;
use std::sync::Arc;

use lara_graph::{Direction, EdgeLabel, NodeLabel};
use leaph_gql::value::uuid::Uuid;
use oleaph_codec::{DecodeError, Order, Reader, put_bytes};
use oleaph_data::{Beside, edge_record_key};
use oleaph_graph::{
    Ask, Bounds, Degree, Ends, Fans, GlobalVertexId, Neighbors, NodeLabels, Refusal, Vgp,
};

pub use self::bulletin::Bulletin;
use crate::catalog::index::IndexId;
use crate::catalog::index::entry::Stretch;
use crate::catalog::layout::{Bond, Numbered, node_of};
use crate::catalog::mark::Mark;
use crate::catalog::numbers::as_named;
use crate::catalog::permit::criterion::Criterion;
use crate::catalog::table::preset::Uuids;
use crate::catalog::table::sequence::{Resume, Sequence};

/// How many bytes the name of a channel has at most, as names have in
/// `PostgreSQL`.
const LONGEST_CHANNEL: usize = 63;

/// The same of a payload: those who want to say more keep it in a table and
/// say where.
const LONGEST_PAYLOAD: usize = 7999;

/// What `pg_notify` has those told who listen on a channel, once the change
/// that it is a part of is made.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Notice {
    channel: String,
    payload: String,
}

/// Why a [`Notice`] is none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Untellable {
    /// Its channel has no name.
    #[error("channel name cannot be empty")]
    Nameless,
    /// That is too long.
    #[error("channel name too long")]
    Channel,
    /// What it says is.
    #[error("payload string too long")]
    Payload,
}

impl Notice {
    /// `payload` for those who listen on `channel`.
    ///
    /// # Errors
    ///
    /// When either cannot be what it is to be.
    pub fn new(channel: String, payload: String) -> Result<Self, Untellable> {
        if channel.is_empty() {
            Err(Untellable::Nameless)
        } else if channel.len() > LONGEST_CHANNEL {
            Err(Untellable::Channel)
        } else if payload.len() > LONGEST_PAYLOAD {
            Err(Untellable::Payload)
        } else {
            Ok(Self { channel, payload })
        }
    }

    /// Where it is told.
    #[must_use]
    pub fn channel(&self) -> &str {
        &self.channel
    }

    /// What is told.
    #[must_use]
    pub fn payload(&self) -> &str {
        &self.payload
    }

    /// Appends it to `out`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.channel.as_bytes())?;
        put_bytes(out, self.payload.as_bytes())
    }

    /// Takes what [`Self::encode`] appended off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut text =
            || String::from_utf8(reader.bytes()?.to_vec()).map_err(|_| DecodeError::Invalid);
        let (channel, payload) = (text()?, text()?);
        Self::new(channel, payload).map_err(|_| DecodeError::Invalid)
    }
}

/// Who hears of the notices that a graph takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is nobody else")]
pub enum Heeded {
    /// Whoever listens where they are told.
    Whoever,
    /// Nobody can.
    Nobody,
}

/// What a sequence was asked came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no other end")]
pub enum Counted<T> {
    /// It is done, and comes to this.
    Done(T),
    /// The sequence has fewer numbers left than were asked for.
    Spent,
    /// There is no such sequence any more.
    Gone,
}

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

/// The first entries that there are in a stretch of an index.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "it says all that tells it")]
pub struct Beginning {
    /// Where they lie.
    pub stretch: Stretch,
    /// How many are wanted at most.
    pub most: u32,
}

impl Beginning {
    /// Whether these are all that there are, where so many were `found`. Whoever was
    /// asked may have told of more than were wanted: of all.
    pub(crate) fn has_all(&self, found: usize) -> bool {
        u32::try_from(found) != Ok(self.most)
    }
}

/// A page of the entries that an index has beside the vertices of a
/// partition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "it says all that tells it")]
pub struct Page {
    /// The partition.
    pub partition: Vgp,
    /// Where they lie, all of it beside the partition.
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

/// What is asked of an index of the words of texts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "it says all that tells it")]
pub struct Scoring {
    /// The index.
    pub index: IndexId,
    /// The words that are looked for.
    pub words: Arc<str>,
    /// The texts that they are looked for in.
    pub among: Among,
    /// The texts that there are.
    pub counted: Population,
}

/// Of which vertices there are texts, to whoever asks how well some go with
/// words. How rare a word is, and how long a text, is told by these alone: no
/// other has to do with an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "all are, or it is said which")]
pub enum Population {
    /// All that the index has.
    All,
    /// None but these, in ascending order.
    Only(Arc<[GlobalVertexId]>),
    /// Those of which this is so.
    Where(Criterion),
}

/// Which texts words are looked for in.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "some are known or none")]
pub enum Among {
    /// Those of these vertices.
    These(Vec<GlobalVertexId>),
    /// All of them, of which no more than so many are told of: the best.
    Best(u32),
}

/// What an index of the words of texts makes of a [`Scoring`].
#[derive(Debug, Clone, PartialEq)]
#[expect(clippy::exhaustive_enums, reason = "it can tell, not yet, or never")]
pub enum Scored {
    /// Nothing yet: it is still to be built where the vertices are.
    Unbuilt,
    /// Nothing ever: nobody keeps the words for whoever reads this graph.
    Never,
    /// How well the text of each vertex goes with the words, greater than
    /// zero, the best first where these are asked for; none for one in which
    /// there is none of them.
    Told(Vec<(GlobalVertexId, f64)>),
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

/// How many `vertices` there are.
pub(crate) fn counted(vertices: &[GlobalVertexId]) -> u64 {
    u64::try_from(vertices.len()).unwrap_or(u64::MAX)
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

    /// Where the edges that the graph has under `label` lead in `direction`
    /// from each of `vertices`; `None` when one of them is not read.
    fn fans(
        &self,
        vertices: &[GlobalVertexId],
        label: EdgeLabel,
        direction: Direction,
    ) -> impl Future<Output = Result<Option<Fans>, Self::Error>> + Send {
        async move {
            let asks = vertices.iter();
            let asks = asks.map(|vertex| Neighbors::new(*vertex, label, direction));
            let asks: Vec<_> = asks.collect();
            let mut others = self.read(&asks).await?.into_iter();
            Ok(others.try_fold(Fans::of(asks.len()), |mut fans, some| {
                fans.push(some.ok()?);
                Some(fans)
            }))
        }
    }

    /// How many edges the graph has under `label` in `direction` from each of
    /// `vertices`; `None` when one of them is not read.
    fn degrees(
        &self,
        vertices: &[GlobalVertexId],
        label: EdgeLabel,
        direction: Direction,
    ) -> impl Future<Output = Result<Option<Vec<u32>>, Self::Error>> + Send {
        async move {
            let asks = vertices.iter();
            let asks = asks.map(|vertex| Neighbors::new(*vertex, label, direction));
            let asks: Vec<_> = asks.map(Degree::new).collect();
            let degrees = self.read(&asks).await?.into_iter();
            Ok(degrees.map(Result::ok).collect())
        }
    }

    /// Whether each of `vertices` carries `label`; `None` when one of them is
    /// not read.
    fn labeled(
        &self,
        vertices: &[GlobalVertexId],
        label: NodeLabel,
    ) -> impl Future<Output = Result<Option<Vec<bool>>, Self::Error>> + Send {
        async move {
            let asks: Vec<_> = vertices.iter().copied().map(NodeLabels::new).collect();
            let labels = self.read(&asks).await?.into_iter();
            let carries = labels.map(|labels| Some(labels.ok()?.contains(&label)));
            Ok(carries.collect())
        }
    }

    /// Has `see` see what each of `records` holds, with its place among them.
    fn see_records(
        &self,
        records: &[RecordOf],
        mut see: impl FnMut(usize, Option<&[u8]>) + Send,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        async move {
            let held = self.records(records).await?;
            for (place, one) in held.iter().enumerate() {
                see(place, one.as_deref());
            }
            Ok(())
        }
    }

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

    /// The vertices that carry `label`, ascending, but for those that it knows
    /// at once to have something that one of `bounds` rules out: maybe none.
    fn sifted(
        &self,
        label: NodeLabel,
        _bounds: &[Bounds],
    ) -> impl Future<Output = Result<Vec<GlobalVertexId>, Self::Error>> + Send {
        self.vertices(Some(label))
    }

    /// How many vertices there are: those that carry `label`, or all of them
    /// without one.
    fn count(
        &self,
        label: Option<NodeLabel>,
    ) -> impl Future<Output = Result<u64, Self::Error>> + Send {
        async move { Ok(counted(&self.vertices(label).await?)) }
    }

    /// Whether whoever reads an edge here is told of it wherever its other end
    /// lies: then no vertex there has yet to be looked at for that.
    fn sees_every_end(&self) -> bool {
        true
    }

    /// What it has of its indexes in each of `stretches`, in their order.
    fn listing(
        &self,
        stretches: &[Stretch],
    ) -> impl Future<Output = Result<Listing, Self::Error>> + Send;

    /// The first entries that it has in each of `beginnings`, in their order: all of
    /// them, or so many as are wanted.
    fn beginnings(
        &self,
        beginnings: &[Beginning],
    ) -> impl Future<Output = Result<Listing, Self::Error>> + Send {
        async move {
            let stretches = beginnings.iter().map(|one| one.stretch.clone());
            self.listing(&stretches.collect::<Vec<_>>()).await
        }
    }

    /// What it has where each of `pages` is, in their order.
    fn paged(&self, pages: &[Page])
    -> impl Future<Output = Result<Vec<Paged>, Self::Error>> + Send;

    /// What the indexes make of each of `scorings`, in their order: nothing
    /// ever, unless it says otherwise.
    fn scored(
        &self,
        scorings: &[Scoring],
    ) -> impl Future<Output = Result<Vec<Scored>, Self::Error>> + Send {
        ready(Ok(vec![Scored::Never; scorings.len()]))
    }

    /// The next `count` numbers of `sequence`, in its order, which nobody else
    /// gets. One that nothing is written to keeps none, so any will do.
    fn numbers(
        &self,
        sequence: Sequence,
        count: usize,
    ) -> impl Future<Output = Result<Counted<Vec<i64>>, Self::Error>> + Send {
        let next = sequence.after(0, count);
        let given = next.map(|next| Counted::Done(sequence.given(next, count)));
        ready(Ok(given.unwrap_or(Counted::Spent)))
    }

    /// How far `sequence` came, as it is kept; `None` where nothing is. One
    /// that nothing is written to gave none.
    fn reached(
        &self,
        _sequence: Sequence,
    ) -> impl Future<Output = Result<Option<i64>, Self::Error>> + Send {
        ready(Ok(Some(0)))
    }

    /// Has `sequence` go on with `number`, or after it, as `resume` says.
    fn resume(
        &self,
        _sequence: Sequence,
        _number: i64,
        _resume: Resume,
    ) -> impl Future<Output = Result<Counted<()>, Self::Error>> + Send {
        ready(Ok(Counted::Done(())))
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

    /// Takes `notices` for those who listen, to be told once what is changed is
    /// so. Whether they will be.
    fn notify(&self, _notices: Vec<Notice>) -> Heeded {
        Heeded::Nobody
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId as Number};
    use oleaph_data::{Beside, NodeId, edge_record_key};
    use oleaph_graph::{Ends, GlobalVertexId, Vgp};

    use super::{LONGEST_CHANNEL, LONGEST_PAYLOAD, Notice, RecordOf, Untellable};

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

    #[test]
    fn a_notice_is_no_longer_than_it_may_be() {
        let of =
            |channel: usize, payload: usize| Notice::new("c".repeat(channel), "p".repeat(payload));
        for (channel, payload) in [(1, 0), (LONGEST_CHANNEL, LONGEST_PAYLOAD)] {
            let notice = of(channel, payload).unwrap();
            assert_eq!(notice.channel().len(), channel);
            assert_eq!(notice.payload().len(), payload);
        }
        assert_eq!(of(0, 1), Err(Untellable::Nameless));
        assert_eq!(of(LONGEST_CHANNEL + 1, 1), Err(Untellable::Channel));
        assert_eq!(of(1, LONGEST_PAYLOAD + 1), Err(Untellable::Payload));
    }
}
