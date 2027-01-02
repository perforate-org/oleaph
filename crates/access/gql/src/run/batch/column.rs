//! Rows by their places: what all of them hold in one lies together.

use std::collections::BTreeSet;
use std::iter::successors;
use std::sync::Arc;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use super::alike::picked;
use super::nodes::{Distinct, Nodes};
use crate::plan::Slot;
use crate::row::element::{Edge, Element};
use crate::row::{Held, Part, Row};
use crate::run::facts::gathered::weight::Weigh;

/// What rows hold in one place, in their order.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Column {
    /// A vertex each.
    Nodes(Nodes),
    /// An edge each.
    Edges(Vec<Edge>),
    /// A [`Value::Uint64`] each, as how many rows one stands for.
    Counts(Vec<u64>),
    /// What a vertex has, for the one that each row has.
    Beside(Beside),
    /// Anything.
    Mixed(Vec<Held>),
}

/// Something of the vertices that rows have, once for each vertex.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Beside {
    /// The column of the vertices.
    pub nodes: Arc<Column>,
    /// What each of the [distinct](Nodes::distinct) ones has.
    pub each: Arc<Column>,
}

impl Beside {
    /// What `held` makes of what the vertex of the row at `place` has.
    fn of<T>(&self, place: usize, held: impl Fn(&Column, usize) -> T) -> Option<T> {
        let Column::Nodes(nodes) = &*self.nodes else {
            return None;
        };
        Some(held(&self.each, nodes.distinct().place(place)))
    }
}

/// What `held` holds, all of it by `of`, if that is so of each.
fn all<T>(held: &[Held], of: impl Fn(&Held) -> Option<T>) -> Option<Vec<T>> {
    // Most columns that are none of these say so at once.
    let _is_one = of(held.first()?)?;
    held.iter().map(of).collect()
}

impl Column {
    /// `held` as it is kept best.
    pub(super) fn of(held: Vec<Held>) -> Self {
        let edge = |one: &Held| match one.part() {
            Part::Element(Element::Edge(edge)) => Some(*edge),
            Part::Element(_) | Part::Value(_) => None,
        };
        let count = |one: &Held| match one.part() {
            Part::Value(Value::Uint64(count)) => Some(*count),
            Part::Element(_) | Part::Value(_) => None,
        };
        if let Some(nodes) = all(&held, Held::vertex) {
            return Self::Nodes(nodes.into());
        }
        if let Some(edges) = all(&held, edge) {
            return Self::Edges(edges);
        }
        all(&held, count).map_or(Self::Mixed(held), Self::Counts)
    }

    /// What the row at `place` holds.
    pub(super) fn held(&self, place: usize) -> Held {
        let held = match self {
            Self::Nodes(nodes) => nodes.of(place).map(|node| Element::Node(node).into()),
            Self::Edges(edges) => edges.get(place).map(|edge| Element::Edge(*edge).into()),
            Self::Counts(counts) => counts.get(place).map(|count| Value::Uint64(*count).into()),
            Self::Beside(beside) => beside.of(place, Self::held),
            Self::Mixed(held) => held.get(place).cloned(),
        };
        held.unwrap_or(Held::NOTHING)
    }

    /// Whether the row at `place` holds nothing.
    pub(super) fn is_null(&self, place: usize) -> bool {
        match self {
            Self::Nodes(_) | Self::Edges(_) | Self::Counts(_) => false,
            Self::Beside(beside) => beside.of(place, Self::is_null).unwrap_or(true),
            Self::Mixed(held) => held.get(place).is_none_or(|held| *held == Held::NOTHING),
        }
    }

    /// What the rows at `places` hold, in the order of these.
    pub(super) fn at(&self, places: &[u32]) -> Self {
        match self {
            Self::Nodes(nodes) => Self::Nodes(nodes.at(places)),
            Self::Edges(edges) => Self::Edges(picked(edges, places)),
            Self::Counts(counts) => Self::Counts(picked(counts, places)),
            Self::Beside(_) => {
                let places = places
                    .iter()
                    .filter_map(|place| usize::try_from(*place).ok());
                Self::of(places.map(|place| self.held(place)).collect())
            }
            Self::Mixed(held) => Self::Mixed(picked(held, places)),
        }
    }

    /// About how many bytes it takes.
    fn weight(&self) -> usize {
        match self {
            Self::Nodes(nodes) => nodes.weight(),
            Self::Edges(edges) => size_of_val(edges.as_slice()),
            Self::Counts(counts) => size_of_val(counts.as_slice()),
            Self::Beside(beside) => beside.each.weight(),
            Self::Mixed(held) => Weigh::weigh_all(held),
        }
    }

    /// About how many bytes that takes which the row at `place` holds.
    fn weight_of(&self, place: usize) -> usize {
        match self {
            Self::Nodes(_) => size_of::<GlobalVertexId>(),
            Self::Edges(_) => size_of::<Edge>(),
            Self::Counts(_) => size_of::<u64>(),
            Self::Beside(beside) => beside.of(place, Self::weight_of).unwrap_or(0),
            Self::Mixed(held) => held.get(place).map_or(0, Weigh::weight),
        }
    }

    /// The column of the vertices that all it holds is of, `this` being
    /// itself.
    pub(super) fn base(this: &Arc<Self>) -> Option<&Arc<Self>> {
        match &**this {
            Self::Nodes(_) => Some(this),
            Self::Beside(beside) => Some(&beside.nodes),
            Self::Edges(_) | Self::Counts(_) | Self::Mixed(_) => None,
        }
    }
}

/// Rows, column by column.
#[derive(Debug, Clone, Default)]
pub(super) struct Batch {
    rows: usize,
    /// By their places; `None` where no row holds anything.
    columns: Vec<Option<Arc<Column>>>,
}

impl Batch {
    /// `rows`.
    pub(super) fn of(rows: Vec<Row>) -> Self {
        let mut batch = Self::empty(rows.len());
        let mut rows: Vec<_> = rows.into_iter().map(Row::into_iter).collect();
        let widest = rows.iter().map(ExactSizeIterator::len).max();
        let widest = widest.unwrap_or_default();
        for slot in places().take(widest) {
            let held: Vec<_> = rows
                .iter_mut()
                .map(|row| row.next().unwrap_or(Held::NOTHING))
                .collect();
            if held.iter().any(|held| *held != Held::NOTHING) {
                batch.put(slot, Column::of(held));
            }
        }
        batch
    }

    /// So many `rows`, which hold nothing.
    pub(super) const fn empty(rows: usize) -> Self {
        Self {
            rows,
            columns: Vec::new(),
        }
    }

    /// How many rows there are.
    pub(super) const fn len(&self) -> usize {
        self.rows
    }

    /// What the rows hold in `slot`, if any does.
    pub(super) fn column(&self, slot: Slot) -> Option<&Arc<Column>> {
        self.columns.get(slot.get())?.as_ref()
    }

    /// The vertices in `slot`, if each row has one there.
    pub(super) fn nodes(&self, slot: Slot) -> Option<&Nodes> {
        match &**self.column(slot)? {
            Column::Nodes(nodes) => Some(nodes),
            Column::Edges(_) | Column::Counts(_) | Column::Beside(_) | Column::Mixed(_) => None,
        }
    }

    /// The column of the vertices that all is of what the rows hold in the
    /// places `read`, if it is of one of each row.
    pub(super) fn base(&self, read: &BTreeSet<Slot>) -> Option<&Arc<Column>> {
        // Nothing is nothing of any vertex.
        let columns = read.iter().filter_map(|slot| self.column(*slot));
        let mut bases = columns.map(Column::base);
        let base = bases.next()??;
        let is_same = |other: Option<&Arc<Column>>| other.is_some_and(|one| Arc::ptr_eq(one, base));
        bases.all(is_same).then_some(base)
    }

    /// The first row with each of the vertices of `base`, one of its columns,
    /// in the order of these.
    pub(super) fn first(&self, base: &Arc<Column>, distinct: &Distinct) -> Option<Self> {
        let firsts = distinct.firsts()?;
        let first = |column: &Arc<Column>| {
            if !Column::base(column).is_some_and(|of| Arc::ptr_eq(of, base)) {
                return Arc::new(column.at(firsts));
            }
            if let Column::Beside(beside) = &**column {
                Arc::clone(&beside.each)
            } else {
                Arc::new(Column::Nodes(distinct.nodes()))
            }
        };
        let columns = self.columns.iter().map(|column| column.as_ref().map(first));
        Some(Self {
            rows: firsts.len(),
            columns: columns.collect(),
        })
    }

    /// The rows, with what they hold in the places `live` alone.
    pub(super) fn with_only(&self, live: &BTreeSet<Slot>) -> Self {
        let mut rows = Self::empty(self.rows);
        for (slot, column) in self.filled().filter(|(slot, _)| live.contains(slot)) {
            rows.put(slot, Arc::clone(column));
        }
        rows
    }

    /// The places where rows hold something, and what.
    pub(super) fn filled(&self) -> impl Iterator<Item = (Slot, &Arc<Column>)> {
        let columns = places().zip(&self.columns);
        columns.filter_map(|(slot, column)| Some((slot, column.as_ref()?)))
    }

    /// Has the rows hold what `column`, which has as many entries, does in
    /// `slot`.
    pub(super) fn put(&mut self, slot: Slot, column: impl Into<Arc<Column>>) {
        self.set(slot, Some(column.into()));
    }

    /// Has the rows hold `column` in `slot`, or nothing.
    pub(super) fn set(&mut self, slot: Slot, column: Option<Arc<Column>>) {
        let width = self.columns.len().max(slot.next().get());
        self.columns.resize(width, None);
        if let Some(there) = self.columns.get_mut(slot.get()) {
            *there = column;
        }
    }

    /// About how many bytes they take.
    pub(super) fn weight(&self) -> usize {
        let columns = self.columns.iter().flatten();
        let weights = columns.map(|column| column.weight());
        weights.fold(0, usize::saturating_add)
    }

    /// About how many bytes the rows [at](Self::at) `places` take.
    pub(super) fn weight_at(&self, places: &[u32]) -> usize {
        let columns = self.columns.iter().flatten();
        let weights = columns.flat_map(|column| {
            let places = places.iter();
            let places = places.filter_map(|place| usize::try_from(*place).ok());
            places.map(|place| column.weight_of(place))
        });
        weights.fold(0, usize::saturating_add)
    }

    /// The rows at `places`, in the order of these.
    pub(super) fn at(&self, places: &[u32]) -> Self {
        let columns = self.columns.iter();
        let picked = columns.map(|column| Some(Arc::new(column.as_ref()?.at(places))));
        Self {
            rows: places.len(),
            columns: picked.collect(),
        }
    }

    /// Those of the rows of which `are_kept` says so.
    pub(super) fn only(self, are_kept: &[bool]) -> Self {
        if are_kept.iter().all(|is_kept| *is_kept) {
            return self;
        }
        let kept = (0_u32..).zip(are_kept).filter(|(_, is_kept)| **is_kept);
        let kept: Vec<_> = kept.map(|(place, _)| place).collect();
        self.at(&kept)
    }

    /// The rows, each by itself.
    pub(super) fn into_rows(self) -> Vec<Row> {
        let filled: Vec<_> = self.filled().collect();
        let row = |place| {
            Row::of(
                filled
                    .iter()
                    .map(|(slot, column)| (*slot, column.held(place))),
            )
        };
        (0..self.rows).map(row).collect()
    }
}

/// The places that rows have, in order.
fn places() -> impl Iterator<Item = Slot> {
    successors(Some(Slot::FIRST), |place| Some(place.next()))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lara_graph::EdgeLabel;
    use leaph_gql::Value;
    use oleaph_graph::{Ends, GlobalVertexId};

    use super::{Batch, Beside, Column};
    use crate::plan::Slot;
    use crate::row::element::{Edge, Element};
    use crate::row::{Held, Row};

    #[test]
    fn rows_are_the_same_by_their_places() {
        let vertex = |bits| GlobalVertexId::from_bits(bits).unwrap();
        let node = |bits| Held::from(Element::Node(vertex(bits)));
        let edge = |nth| {
            let ends = Ends::new(vertex(1), EdgeLabel::new(1), vertex(2));
            Held::from(Element::Edge(Edge::new(ends, nth)))
        };
        let count = |count| Held::from(Value::Uint64(count));
        let text = |text: &str| Held::from(Value::Text(text.into()));
        let rows = [
            [node(1), edge(0), count(1), text("a"), node(4)],
            [node(2), edge(1), count(2), Held::NOTHING, count(5)],
            [node(3), edge(2), count(3), text("c"), edge(6)],
        ];
        let first = Slot::FIRST;
        let (one, two) = (first.next(), first.next().next());
        let slots = [first, one, two, two.next().next(), two.next()];
        let rows = rows.map(|held| Row::of(slots.into_iter().zip(held)));
        let batch = Batch::of(rows.to_vec());
        let kinds: Vec<_> = batch
            .filled()
            .map(|(_, column)| match &**column {
                Column::Nodes(_) => "nodes",
                Column::Edges(_) => "edges",
                Column::Counts(_) => "counts",
                Column::Beside(_) => "beside",
                Column::Mixed(_) => "mixed",
            })
            .collect();
        assert_eq!(kinds, ["nodes", "edges", "counts", "mixed", "mixed"]);
        let [a, b, c] = rows;
        let picked = batch.at(&[2, 0, 0]).into_rows();
        assert_eq!(picked, [c.clone(), a.clone(), a.clone()]);
        let kept = batch.clone().only(&[true, false, true]);
        assert_eq!(kept.into_rows(), [a.clone(), c.clone()]);
        assert_eq!(batch.into_rows(), [a, b, c]);
    }

    #[test]
    fn rows_that_hold_nothing_are_still_so_many() {
        let batch = Batch::of(vec![Row::default(); 3]);
        assert_eq!(batch.len(), 3);
        assert_eq!(batch.into_rows(), vec![Row::default(); 3]);
    }

    fn vertex(bits: u64) -> GlobalVertexId {
        GlobalVertexId::from_bits(bits).unwrap()
    }

    fn integers(of: &[i64]) -> Arc<Column> {
        let held = of.iter().map(|number| Held::from(Value::Int64(*number)));
        Arc::new(Column::of(held.collect()))
    }

    /// Rows with the vertices 7, 3, 7, and beside each what `each` has of the
    /// distinct ones, 3 and 7.
    fn beside(each: &[i64]) -> (Batch, Arc<Column>) {
        let nodes = [7, 3, 7].map(vertex).to_vec();
        let nodes = Arc::new(Column::Nodes(nodes.into()));
        let mut rows = Batch::empty(3);
        rows.put(Slot::FIRST, Arc::clone(&nodes));
        let beside = Beside {
            nodes: Arc::clone(&nodes),
            each: integers(each),
        };
        rows.put(Slot::FIRST.next(), Column::Beside(beside));
        (rows, nodes)
    }

    #[test]
    fn what_vertices_have_is_kept_once_for_each() {
        let (rows, nodes) = beside(&[30, 70]);
        let [first, second] = [Slot::FIRST, Slot::FIRST.next()];
        let column = rows.column(second).unwrap();
        let held: Vec<_> = (0..4).map(|place| column.held(place)).collect();
        let number = |number| Held::from(Value::Int64(number));
        assert_eq!(held, [number(70), number(30), number(70), Held::NOTHING]);
        let nulls: Vec<_> = (0..4).map(|place| column.is_null(place)).collect();
        assert_eq!(nulls, [false, false, false, true]);
        assert_eq!(column.at(&[1, 0]), *integers(&[30, 70]));

        let base = rows.base(&[first, second].into()).unwrap();
        assert!(Arc::ptr_eq(base, &nodes));
        // A place that no row has anything in is of any vertex.
        assert!(rows.base(&[second, second.next()].into()).is_some());
        assert!(rows.base(&[second.next()].into()).is_none());
        let mut more = rows.clone();
        more.put(second.next(), integers(&[1, 2, 3]));
        assert!(more.base(&[second, second.next()].into()).is_none());

        let Column::Nodes(each) = &*nodes else {
            panic!("vertices");
        };
        let few = more.first(&nodes, each.distinct()).unwrap();
        assert_eq!(few.len(), 2);
        let of = |slot: Slot| few.column(slot).unwrap();
        assert_eq!(
            **of(first),
            Column::Nodes([3, 7].map(vertex).to_vec().into())
        );
        assert_eq!(*of(second), integers(&[30, 70]));
        assert_eq!(*of(second.next()), integers(&[2, 1]));
        let alone = more.with_only(&[second].into());
        assert_eq!((alone.len(), alone.filled().count()), (3, 1));
        assert!(alone.column(second).is_some());
    }

    #[test]
    fn rows_that_all_have_a_vertex_of_their_own_are_not_made_fewer() {
        let nodes = Arc::new(Column::Nodes([1, 2, 3].map(vertex).to_vec().into()));
        let mut rows = Batch::empty(3);
        rows.put(Slot::FIRST, Arc::clone(&nodes));
        let Column::Nodes(each) = &*nodes else {
            panic!("vertices");
        };
        assert!(each.repeated().is_none());
        assert!(rows.first(&nodes, each.distinct()).is_none());
        assert_eq!(each.distinct().spread(vec![4, 5, 6]), [4, 5, 6]);
        assert_eq!(each.distinct().place(2), 2);
    }
}
