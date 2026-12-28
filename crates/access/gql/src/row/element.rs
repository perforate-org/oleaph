//! What a row holds of the graph: its vertices, its edges, and the walks
//! along them, as values of their own kind among a query's other values.
//!
//! As bytes, which one part of a query hands to another:
//!
//! ```text
//! node = 1 u64(vertex)
//! edge = 2 u64(from) u64(to) u16(label) u64(nth)
//! walk = 3 u64(start) edge*, each without its kind
//! id   = 4 u64(vertex)
//! ```
//!
//! What a client writes under a property never holds any of it: only what
//! one part of a query hands to another is read with [`Elements`].

use std::any::Any;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash as _, Hasher};
use std::sync::Arc;

use lara_graph::EdgeLabel;
use leaph_gql::Value;
use leaph_gql::value::{ExtensionBinaryDecode, ExtensionValue, ValueBinaryError};
use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::{Ends, GlobalVertexId};

use crate::catalog::bond::{Bond, Numbered};
use crate::catalog::layout::Layouts;
use crate::catalog::numbers::{Form, as_named};

/// An edge: its ends, its label, and which of the edges alike it is. One
/// that has properties carries a number, which says where the graph keeps them
/// or what they are. Those without any carry nothing, so any order of them will
/// do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Edge {
    from: GlobalVertexId,
    to: GlobalVertexId,
    /// As the graph numbers it, which tells whether it has properties there.
    label: EdgeLabel,
    nth: u64,
}

impl Edge {
    /// The `nth` of the edges `ends`, from zero, or the one of them that
    /// carries that number.
    pub(crate) const fn new(ends: Ends, nth: u64) -> Self {
        Self {
            from: ends.from(),
            to: ends.to(),
            label: ends.label(),
            nth,
        }
    }

    /// Its ends and its label, as the graph has them.
    pub(crate) const fn ends(self) -> Ends {
        Ends::new(self.from, self.label, self.to)
    }

    /// Which of the edges alike it is.
    pub(crate) const fn nth(self) -> u64 {
        self.nth
    }

    /// The vertex it leaves.
    pub(crate) const fn from(self) -> GlobalVertexId {
        self.from
    }

    /// The vertex it enters.
    pub(crate) const fn to(self) -> GlobalVertexId {
        self.to
    }

    /// Its label, as queries know it.
    pub(crate) const fn label(self) -> EdgeLabel {
        as_named(self.label)
    }

    /// The number it carries, if the graph keeps its properties by that.
    pub(crate) fn number(self) -> Option<u64> {
        (Form::of(self.label) == Some(Form::Numbered)).then_some(self.nth)
    }

    /// The number it carries, if that is its properties.
    pub(crate) fn packed(self) -> Option<u64> {
        (Form::of(self.label) == Some(Form::Packed)).then_some(self.nth)
    }

    /// The number it carries, if it has properties.
    pub(crate) fn told(self) -> Option<Numbered> {
        let number = self.number().or_else(|| self.packed())?;
        Some(Numbered {
            ends: self.ends(),
            number,
        })
    }

    /// It with what it carries, where the edges of labels have their properties
    /// with them as `layouts` say; `None` when they do not say of its.
    pub(crate) fn bond(self, layouts: &Layouts) -> Option<Bond> {
        let ends = self.ends();
        if let Some(number) = self.packed() {
            let layout = layouts.get(self.label())?;
            return Some(Bond::Packed(ends, layout.value(number)?));
        }
        Some(self.number().map_or(Bond::Bare(ends), |number| {
            Bond::Numbered(Numbered { ends, number })
        }))
    }

    /// The end of it across from `vertex`: itself, for a loop.
    fn across(self, vertex: GlobalVertexId) -> GlobalVertexId {
        if vertex == self.from {
            self.to
        } else {
            self.from
        }
    }
}

/// A walk through the graph: a vertex, then edge after edge, each with the
/// vertex it leads to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Walk {
    start: GlobalVertexId,
    hops: Vec<(Edge, GlobalVertexId)>,
}

impl Walk {
    /// The walk that stays at `start`.
    pub(crate) const fn at(start: GlobalVertexId) -> Self {
        Self {
            start,
            hops: Vec::new(),
        }
    }

    /// The walk from `start` along `edges`, each of which goes on from where
    /// the one before led.
    pub(crate) fn through(start: GlobalVertexId, edges: Vec<Edge>) -> Self {
        let mut end = start;
        let hops = edges.into_iter().map(|edge| {
            end = edge.across(end);
            (edge, end)
        });
        Self {
            start,
            hops: hops.collect(),
        }
    }

    /// This walk and then `edge`.
    pub(crate) fn along(&self, edge: Edge) -> Self {
        let mut hops = self.hops.clone();
        hops.push((edge, edge.across(self.end())));
        Self {
            start: self.start,
            hops,
        }
    }

    /// The walk of every edge left in `reader`, each of which must go on
    /// from where the one before led.
    fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut walk = Self::at(read_vertex(reader)?);
        while reader.remaining() > 0 {
            let edge = read_edge(reader)?;
            let end = walk.end();
            if ![edge.from, edge.to].contains(&end) {
                return Err(DecodeError::Invalid);
            }
            walk.hops.push((edge, edge.across(end)));
        }
        Ok(walk)
    }

    /// How many edges it takes.
    pub(crate) const fn len(&self) -> usize {
        self.hops.len()
    }

    /// The vertex it comes to.
    pub(crate) fn end(&self) -> GlobalVertexId {
        self.hops.last().map_or(self.start, |(_, vertex)| *vertex)
    }

    /// Its edges, in order.
    pub(crate) fn edges(&self) -> impl Iterator<Item = Edge> {
        self.hops.iter().map(|(edge, _)| *edge)
    }

    /// Its vertices, in order: one more than its edges.
    pub(crate) fn vertices(&self) -> impl DoubleEndedIterator<Item = GlobalVertexId> {
        let reached = self.hops.iter().map(|(_, vertex)| *vertex);
        std::iter::once(self.start).chain(reached)
    }

    /// Its vertices and edges by turns, as values.
    pub(crate) fn elements(&self) -> Vec<Value> {
        let hops = self
            .hops
            .iter()
            .flat_map(|(edge, vertex)| [Element::Edge(*edge), Element::Node(*vertex)]);
        std::iter::once(Element::Node(self.start))
            .chain(hops)
            .map(Element::into_value)
            .collect()
    }
}

/// A part of the graph that may have properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Owner {
    /// A vertex.
    Node(GlobalVertexId),
    /// An edge.
    Edge(Edge),
}

impl Owner {
    /// The vertex, unless it is an edge.
    pub(crate) const fn vertex(self) -> Option<GlobalVertexId> {
        match self {
            Self::Node(vertex) => Some(vertex),
            Self::Edge(_) => None,
        }
    }
}

impl From<Owner> for Element {
    fn from(owner: Owner) -> Self {
        match owner {
            Owner::Node(vertex) => Self::Node(vertex),
            Owner::Edge(edge) => Self::Edge(edge),
        }
    }
}

/// A part of the graph, as a value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Element {
    /// A vertex.
    Node(GlobalVertexId),
    /// An edge.
    Edge(Edge),
    /// A walk.
    Walk(Arc<Walk>),
    /// The id of a new vertex, which is not known before the query is over: it
    /// can only be put into the answer.
    Id(GlobalVertexId),
}

impl Element {
    /// The value a row holds for it.
    pub(crate) fn into_value(self) -> Value {
        Value::Extension(Box::new(self))
    }

    /// The part of the graph `value` is, if it is one.
    pub(crate) fn of(value: &Value) -> Option<&Self> {
        if let Value::Extension(held) = value {
            held.as_any().downcast_ref()
        } else {
            None
        }
    }

    /// It, if it may have properties.
    pub(crate) const fn owner(&self) -> Option<Owner> {
        match self {
            Self::Node(vertex) => Some(Owner::Node(*vertex)),
            Self::Edge(edge) => Some(Owner::Edge(*edge)),
            Self::Walk(_) | Self::Id(_) => None,
        }
    }

    /// The vertex it is, if it is one.
    pub(crate) const fn vertex(&self) -> Option<GlobalVertexId> {
        if let Self::Node(vertex) = self {
            Some(*vertex)
        } else {
            None
        }
    }
}

impl fmt::Display for Element {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Node(vertex) => write!(f, "({vertex})"),
            Self::Edge(edge) => write!(f, "({})-[]->({})", edge.from, edge.to),
            Self::Walk(walk) => write!(f, "a walk of {} edges", walk.len()),
            Self::Id(vertex) => write!(f, "the id of ({vertex})"),
        }
    }
}

impl ExtensionValue for Element {
    fn type_name(&self) -> &str {
        match self {
            Self::Node(_) => "NODE",
            Self::Edge(_) => "EDGE",
            Self::Walk(_) => "PATH",
            Self::Id(_) => "ID",
        }
    }

    fn clone_box(&self) -> Box<dyn ExtensionValue> {
        Box::new(self.clone())
    }

    fn eq_ext(&self, other: &dyn ExtensionValue) -> bool {
        other.as_any().downcast_ref() == Some(self)
    }

    fn cmp_ext(&self, other: &dyn ExtensionValue) -> Option<Ordering> {
        Some(self.cmp(other.as_any().downcast_ref()?))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn compact_kind(&self) -> Option<u8> {
        Some(kind(self))
    }

    fn binary_payload(&self) -> Result<Cow<'_, [u8]>, ValueBinaryError> {
        Ok(Cow::Owned(payload(self)))
    }

    fn hash_join_key(&self, mut hasher: &mut dyn Hasher) {
        self.hash(&mut hasher);
    }
}

const NODE: u8 = 1;
const EDGE: u8 = 2;
const WALK: u8 = 3;
const ID: u8 = 4;

/// The kind of `element`.
const fn kind(element: &Element) -> u8 {
    match element {
        Element::Node(_) => NODE,
        Element::Edge(_) => EDGE,
        Element::Walk(_) => WALK,
        Element::Id(_) => ID,
    }
}

/// `element` but for its kind.
fn payload(element: &Element) -> Vec<u8> {
    let mut out = Vec::new();
    match element {
        Element::Node(vertex) | Element::Id(vertex) => put_vertex(&mut out, *vertex),
        Element::Edge(edge) => put_edge(&mut out, *edge),
        Element::Walk(walk) => {
            put_vertex(&mut out, walk.start);
            for edge in walk.edges() {
                put_edge(&mut out, edge);
            }
        }
    }
    out
}

fn put_vertex(out: &mut Vec<u8>, vertex: GlobalVertexId) {
    out.extend_from_slice(&vertex.to_bits().to_le_bytes());
}

fn put_edge(out: &mut Vec<u8>, edge: Edge) {
    put_vertex(out, edge.from);
    put_vertex(out, edge.to);
    out.extend_from_slice(&edge.label.id().to_le_bytes());
    out.extend_from_slice(&edge.nth.to_le_bytes());
}

/// Reads the parts of the graph that a value holds.
pub(crate) struct Elements;

impl ExtensionBinaryDecode for Elements {
    fn decode_extension_compact(
        &self,
        kind: u8,
        payload: &[u8],
    ) -> Result<Box<dyn ExtensionValue>, ValueBinaryError> {
        let element = read(kind, payload).map_err(|_| ValueBinaryError::InvalidExtensionPayload)?;
        Ok(Box::new(element))
    }
}

/// The element of `kind` that `payload` is.
fn read(kind: u8, payload: &[u8]) -> Result<Element, DecodeError> {
    let mut reader = Reader::new(payload);
    let element = match kind {
        NODE => Element::Node(read_vertex(&mut reader)?),
        EDGE => Element::Edge(read_edge(&mut reader)?),
        WALK => Element::Walk(Arc::new(Walk::read(&mut reader)?)),
        ID => Element::Id(read_vertex(&mut reader)?),
        other => return Err(DecodeError::Tag(other)),
    };
    reader.finish()?;
    Ok(element)
}

fn read_vertex(reader: &mut Reader<'_>) -> Result<GlobalVertexId, DecodeError> {
    GlobalVertexId::from_bits(reader.read()?).ok_or(DecodeError::Invalid)
}

fn read_edge(reader: &mut Reader<'_>) -> Result<Edge, DecodeError> {
    let (from, to) = (read_vertex(reader)?, read_vertex(reader)?);
    let ends = Ends::new(from, EdgeLabel::new(reader.read()?), to);
    Ok(Edge::new(ends, reader.read()?))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cmp::Ordering;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::Hasher as _;
    use std::sync::Arc;

    use lara_graph::{Direction, EdgeLabel};
    use leaph_gql::Value;
    use leaph_gql::value::ExtensionValue as _;
    use oleaph_graph::{Ends, GlobalVertexId};
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::{EDGE, Edge, Element, Elements, ID, NODE, WALK, Walk, put_edge, read};

    fn parts() -> [Element; 4] {
        let [one, other] = [1, 2].map(|bits| GlobalVertexId::from_bits(bits).unwrap());
        let edge = Edge::new(Ends::new(one, EdgeLabel::new(3), other), 0);
        let walk = Walk::at(one).along(edge);
        [
            Element::Node(one),
            Element::Edge(edge),
            Element::Walk(Arc::new(walk)),
            Element::Id(one),
        ]
    }

    #[test]
    fn a_part_of_the_graph_says_what_it_is() {
        let kinds = parts().map(|part| part.type_name().to_owned());
        assert_eq!(kinds, ["NODE", "EDGE", "PATH", "ID"]);
        let [node, edge, walk, id] = parts().map(|part| part.into_value().to_string());
        assert!(edge.contains(&node), "{edge} begins at {node}");
        assert!(walk.contains("1 edge"), "{walk}");
        assert!(id.contains(&node), "{id} is of {node}");
    }

    #[test]
    fn parts_of_the_graph_have_an_order_and_a_hash() {
        let hash = |part: &Element| {
            let mut hasher = DefaultHasher::new();
            part.hash_join_key(&mut hasher);
            hasher.finish()
        };
        let [node, edge, walk, _] = parts();
        assert_eq!(node.cmp_ext(&edge), Some(Ordering::Less));
        assert_eq!(walk.cmp_ext(&walk), Some(Ordering::Equal));
        assert_eq!(hash(&node), hash(&parts()[0]));
        assert_ne!(hash(&node), hash(&edge));
        assert_eq!(Element::of(&Value::Null), None);
    }

    fn vertices() -> impl Strategy<Value = GlobalVertexId> {
        (0_u64..1 << 40).prop_filter_map("a vertex", GlobalVertexId::from_bits)
    }

    /// What `walk` is once it goes on to `next`, in or against the
    /// direction of the edge.
    fn on(walk: &Walk, next: GlobalVertexId, along: Direction, label: u16, nth: u64) -> Walk {
        let [from, to] = if along == Direction::Outgoing {
            [walk.end(), next]
        } else {
            [next, walk.end()]
        };
        walk.along(Edge::new(Ends::new(from, EdgeLabel::new(label), to), nth))
    }

    fn walks() -> impl Strategy<Value = Walk> {
        let way = prop::sample::select(vec![Direction::Outgoing, Direction::Incoming]);
        let hop = (vertices(), way, any::<u16>(), 0_u64..9);
        (vertices(), vec(hop, 0..4)).prop_map(|(start, hops)| {
            let hops = hops.into_iter();
            hops.fold(Walk::at(start), |walk, (next, along, label, nth)| {
                on(&walk, next, along, label, nth)
            })
        })
    }

    /// Values that hold parts of the graph, or lists and records of them.
    pub(crate) fn values() -> impl Strategy<Value = Value> {
        let edge = |walk: Walk| walk.edges().next().map(Element::Edge);
        let element = prop_oneof![
            vertices().prop_map(Element::Node),
            walks().prop_filter_map("an edge", edge),
            walks().prop_map(|walk| Element::Walk(Arc::new(walk))),
        ];
        let plain = prop_oneof![
            Just(Value::Null),
            any::<i64>().prop_map(Value::Int64),
            ".{0,8}".prop_map(Value::Text),
            element.prop_map(Element::into_value),
        ];
        plain.prop_recursive(2, 8, 3, |part| {
            prop_oneof![
                vec(part.clone(), 0..3).prop_map(Value::List),
                vec((".{0,3}", part), 0..3).prop_map(Value::Record),
            ]
        })
    }

    #[test]
    fn an_edge_with_properties_has_the_label_of_those_without() {
        let vertex = GlobalVertexId::from_bits(1).unwrap();
        let edge = |label| Edge::new(Ends::new(vertex, EdgeLabel::new(label), vertex), 7);
        for (label, named, number, packed) in [
            (3, 3, None, None),
            (0x8004, 0x8004, None, None),
            (0x8005, 0x8004, Some(7), None),
            (0x8006, 0x8004, None, Some(7)),
        ] {
            assert_eq!(edge(label).label(), EdgeLabel::new(named));
            assert_eq!(edge(label).number(), number);
            assert_eq!(edge(label).packed(), packed);
            let told = edge(label).told();
            assert_eq!(told.map(|told| told.number), number.or(packed));
            assert!(told.is_none_or(|told| told.ends == edge(label).ends()));
            assert_eq!(edge(label).ends().label(), EdgeLabel::new(label));
        }
    }

    #[test]
    fn a_walk_goes_on_from_where_it_led() {
        let [one, two, three] = [1, 2, 3].map(|bits| GlobalVertexId::from_bits(bits).unwrap());
        let mut bytes = one.to_bits().to_le_bytes().to_vec();
        let edge = |from, to| Edge::new(Ends::new(from, EdgeLabel::new(1), to), 0);
        put_edge(&mut bytes, edge(two, one));
        let walk = Walk::at(one).along(edge(two, one));
        assert_eq!(read(WALK, &bytes), Ok(Element::Walk(Arc::new(walk))));
        put_edge(&mut bytes, edge(one, three));
        assert!(read(WALK, &bytes).is_err(), "it is at two");
    }

    #[test]
    fn what_is_too_long_or_of_no_kind_is_nothing() {
        for (kind, length) in [(NODE, 9), (EDGE, 27), (ID, 9), (0, 8), (5, 8)] {
            assert!(read(kind, &vec![0; length]).is_err(), "{kind} of {length}");
        }
        assert!(read(NODE, &[0; 8]).is_ok());
        assert!(read(ID, &[0; 8]).is_ok());
        assert!(read(EDGE, &[0; 26]).is_ok());
    }

    #[test]
    fn a_property_holds_nothing_of_the_graph() {
        let node = Element::Node(GlobalVertexId::from_bits(1).unwrap()).into_value();
        let bytes = node.to_binary_bytes().unwrap();
        assert!(Value::from_binary_bytes(&bytes).is_err());
        let read = Value::from_binary_bytes_with_extensions(&bytes, &Elements);
        assert_eq!(read, Ok(node));
    }
}
