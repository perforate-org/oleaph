//! What a read of a graph found, as it travels.
//!
//! ```text
//! finding = 1 count u32 | vertex u64 * count
//!         | 2 count u32 | (vertex u64 | maybe) * count
//!         | 3 degree u32
//!         | 4 count u32 | maybe * count
//!         | 5 maybe
//!         | 6 count u32 | label u16 * count
//!         | 7 refusal
//!         | 8 count u32 | (from u64 | label u16 | to u64) * count
//!         | 9 next u32 | bytes u64
//!         | 10 count u32 | (property u16 | value) * count
//! maybe   = 0 | 1 value
//! page    = count u32 | vertex u64 * count
//! ```
//!
//! `refusal` is as [`Answer`](crate::Answer) writes it, and `value` as a
//! [`Change`](crate::Change) does.

use std::num::TryFromIntError;

use lara_graph::NodeLabel;
use oleaph_codec::{DecodeError, Reader};

use crate::id::{Ends, GlobalVertexId};
use crate::read::GraphRead;
use crate::refusal::Refusal;
use crate::value::{AnyProperty, EdgeValue, PropertyValue};

const NEIGHBORS: u8 = 1;
const EDGES: u8 = 2;
const DEGREE: u8 = 3;
const BETWEEN: u8 = 4;
const PROPERTY: u8 = 5;
const LABELS: u8 = 6;
const REFUSED: u8 = 7;
const INCIDENT: u8 = 8;
const ROOM: u8 = 9;
const PROPERTIES: u8 = 10;

const NOTHING: u8 = 0;
const SOMETHING: u8 = 1;

/// A read found more than a `u32` counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a read found more than a u32 counts")]
#[non_exhaustive]
pub struct TooMany;

/// The other ends of the edges of some vertices, those of the first of them
/// before those of the next: a list for all, where one for each would ask
/// for memory as often as there are vertices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fans {
    others: Vec<GlobalVertexId>,
    /// Where the ends of each vertex end.
    until: Vec<usize>,
}

impl Fans {
    /// None yet, of `vertices` vertices.
    #[must_use]
    pub fn of(vertices: usize) -> Self {
        Self {
            others: Vec::with_capacity(vertices),
            until: Vec::with_capacity(vertices),
        }
    }

    /// Adds the `others` of the next vertex.
    pub fn push(&mut self, others: impl IntoIterator<Item = GlobalVertexId>) {
        self.others.extend(others);
        self.until.push(self.others.len());
    }

    /// As [`Self::push`], unless one of them is an error.
    ///
    /// # Errors
    ///
    /// The first that is one: what was added is good for nothing then.
    pub(crate) fn try_push<E>(
        &mut self,
        others: impl IntoIterator<Item = Result<GlobalVertexId, E>>,
    ) -> Result<(), E> {
        for other in others {
            self.others.push(other?);
        }
        self.until.push(self.others.len());
        Ok(())
    }

    /// The other ends, one vertex's after another's.
    #[must_use]
    pub fn others(&self) -> &[GlobalVertexId] {
        &self.others
    }

    /// The other ends of the vertex at `place`, none if there is no such.
    #[must_use]
    pub fn at(&self, place: usize) -> &[GlobalVertexId] {
        let before = place.checked_sub(1).and_then(|last| self.until.get(last));
        let from = before.copied().unwrap_or_default();
        let until = self.until.get(place).copied().unwrap_or_default();
        self.others.get(from..until).unwrap_or_default()
    }

    /// The other ends of each vertex.
    pub fn each(&self) -> impl Iterator<Item = &[GlobalVertexId]> {
        (0..self.until.len()).map(|place| self.at(place))
    }
}

/// What a [`GraphRead`] found, each by the read of its
/// name.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Found {
    /// The vertices, once for each edge.
    Neighbors(Vec<GlobalVertexId>),
    /// The vertices, each with what its edge carries.
    Edges(Vec<(GlobalVertexId, Option<EdgeValue>)>),
    /// How many edges.
    Degree(u32),
    /// What each edge carries, the least first.
    Between(Vec<Option<EdgeValue>>),
    /// The value, if the vertex has one.
    Property(Option<PropertyValue>),
    /// The value of each property that the vertex has one of, by the numbers
    /// of the properties, ascending.
    Properties(Vec<(AnyProperty, PropertyValue)>),
    /// The labels, ascending.
    Labels(Vec<NodeLabel>),
    /// The edges, each once, in no order.
    Incident(Vec<Ends>),
    /// What there is of the partition.
    Room {
        /// How many vertices and ghosts it numbered: what it numbers the next
        /// with.
        next: u32,
        /// The bytes it takes.
        bytes: u64,
    },
}

impl Found {
    /// How many edges it tells of, one by one.
    #[must_use]
    pub const fn edges(&self) -> usize {
        match self {
            Self::Neighbors(vertices) => vertices.len(),
            Self::Edges(edges) => edges.len(),
            Self::Between(values) => values.len(),
            Self::Incident(edges) => edges.len(),
            Self::Degree(_)
            | Self::Property(_)
            | Self::Properties(_)
            | Self::Labels(_)
            | Self::Room { .. } => 0,
        }
    }

    /// What `read` finds of a vertex that has nothing.
    #[must_use]
    pub const fn nothing(read: &GraphRead) -> Self {
        match read {
            GraphRead::Neighbors(_) => Self::Neighbors(Vec::new()),
            GraphRead::Edges(_) => Self::Edges(Vec::new()),
            GraphRead::Degree(_) => Self::Degree(0),
            GraphRead::Between(_) => Self::Between(Vec::new()),
            GraphRead::Property(..) => Self::Property(None),
            GraphRead::Properties(_) => Self::Properties(Vec::new()),
            GraphRead::Labels(_) => Self::Labels(Vec::new()),
            GraphRead::Incident(..) => Self::Incident(Vec::new()),
            GraphRead::Room(_) => Self::Room { next: 0, bytes: 0 },
        }
    }
}

/// What a read found, or why it read nothing.
pub type Finding = Result<Found, Refusal>;

/// Appends what a read found, as the module docs write it.
///
/// # Errors
///
/// [`TooMany`] when it found more than a `u32` counts; nothing is appended
/// then.
pub fn encode(finding: &Finding, out: &mut Vec<u8>) -> Result<(), TooMany> {
    match finding {
        Ok(Found::Neighbors(vertices)) => put_each(out, NEIGHBORS, vertices, |out, vertex| {
            out.extend_from_slice(&vertex.to_bits().to_le_bytes());
        })?,
        Ok(Found::Edges(edges)) => put_each(out, EDGES, edges, |out, (vertex, value)| {
            out.extend_from_slice(&vertex.to_bits().to_le_bytes());
            put_maybe(out, value.as_ref(), EdgeValue::encode);
        })?,
        Ok(Found::Degree(degree)) => {
            out.push(DEGREE);
            out.extend_from_slice(&degree.to_le_bytes());
        }
        Ok(Found::Between(values)) => put_each(out, BETWEEN, values, |out, value| {
            put_maybe(out, value.as_ref(), EdgeValue::encode);
        })?,
        Ok(Found::Property(value)) => {
            out.push(PROPERTY);
            put_maybe(out, value.as_ref(), PropertyValue::encode);
        }
        Ok(Found::Properties(values)) => {
            put_each(out, PROPERTIES, values, |out, (property, value)| {
                out.extend_from_slice(&property.id().to_le_bytes());
                value.encode(out);
            })?;
        }
        Ok(Found::Labels(labels)) => put_each(out, LABELS, labels, |out, label| {
            out.extend_from_slice(&label.id().to_le_bytes());
        })?,
        Ok(Found::Incident(edges)) => put_each(out, INCIDENT, edges, |out, ends| {
            ends.encode(out);
        })?,
        Ok(Found::Room { next, bytes }) => {
            out.push(ROOM);
            out.extend_from_slice(&next.to_le_bytes());
            out.extend_from_slice(&bytes.to_le_bytes());
        }
        Err(refusal) => {
            out.push(REFUSED);
            refusal.encode(out);
        }
    }
    Ok(())
}

/// Takes what a read found off the front of `reader`.
///
/// # Errors
///
/// [`DecodeError::Tag`] for an answer or a refusal this build does not
/// know, [`DecodeError::Invalid`] for a vertex with a reserved bit set or a
/// value no graph keeps, and [`DecodeError::Truncated`] when the input ends
/// inside it.
pub fn decode(reader: &mut Reader<'_>) -> Result<Finding, DecodeError> {
    Ok(Ok(match reader.read::<u8>()? {
        NEIGHBORS => Found::Neighbors(each(reader, GlobalVertexId::decode)?),
        EDGES => Found::Edges(each(reader, |reader| {
            let vertex = GlobalVertexId::decode(reader)?;
            Ok((vertex, maybe(reader, EdgeValue::decode)?))
        })?),
        DEGREE => Found::Degree(reader.read::<u32>()?),
        BETWEEN => Found::Between(each(reader, |reader| maybe(reader, EdgeValue::decode))?),
        PROPERTY => Found::Property(maybe(reader, PropertyValue::decode)?),
        PROPERTIES => Found::Properties(each(reader, |reader| {
            let property = AnyProperty::new(reader.read::<u16>()?);
            Ok((property, PropertyValue::decode(reader)?))
        })?),
        LABELS => Found::Labels(each(reader, |reader| {
            Ok(NodeLabel::new(reader.read::<u16>()?))
        })?),
        INCIDENT => Found::Incident(each(reader, Ends::decode)?),
        ROOM => Found::Room {
            next: reader.read()?,
            bytes: reader.read()?,
        },
        REFUSED => return Ok(Err(Refusal::decode(reader)?)),
        other => return Err(DecodeError::Tag(other)),
    }))
}

/// Appends the vertices a [`Roster`](crate::Roster) found, as the module docs write them.
///
/// # Errors
///
/// When there are more than a `u32` counts; nothing is appended then.
pub fn encode_page(page: &[GlobalVertexId], out: &mut Vec<u8>) -> Result<(), TryFromIntError> {
    out.extend_from_slice(&u32::try_from(page.len())?.to_le_bytes());
    for vertex in page {
        out.extend_from_slice(&vertex.to_bits().to_le_bytes());
    }
    Ok(())
}

/// Takes the vertices a [`Roster`](crate::Roster) found off the front of `reader`.
///
/// # Errors
///
/// [`DecodeError::Invalid`] for a vertex with a reserved bit set, and
/// [`DecodeError::Truncated`] when the input ends inside them.
pub fn decode_page(reader: &mut Reader<'_>) -> Result<Vec<GlobalVertexId>, DecodeError> {
    let count = reader.read::<u32>()?;
    (0..count).map(|_| GlobalVertexId::decode(reader)).collect()
}

/// Appends `tag`, how many `items` there are, and each by `put`.
fn put_each<T>(
    out: &mut Vec<u8>,
    tag: u8,
    items: &[T],
    put: impl Fn(&mut Vec<u8>, &T),
) -> Result<(), TooMany> {
    let count = u32::try_from(items.len()).map_err(|_| TooMany)?;
    out.push(tag);
    out.extend_from_slice(&count.to_le_bytes());
    for item in items {
        put(out, item);
    }
    Ok(())
}

/// Takes items, as [`put_each`] wrote them after its tag, off the front of
/// `reader`.
fn each<T>(
    reader: &mut Reader<'_>,
    mut take: impl FnMut(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    let count = reader.read::<u32>()?;
    // Nothing is reserved by the count alone: a count the input cannot hold
    // fails once the input ends.
    let mut items = Vec::new();
    for _ in 0..count {
        items.push(take(reader)?);
    }
    Ok(items)
}

/// Appends whether there is a `value`, and it by `put`.
fn put_maybe<T>(out: &mut Vec<u8>, value: Option<&T>, put: impl Fn(&T, &mut Vec<u8>)) {
    let Some(value) = value else {
        return out.push(NOTHING);
    };
    out.push(SOMETHING);
    put(value, out);
}

/// Takes what [`put_maybe`] wrote off the front of `reader`.
fn maybe<T>(
    reader: &mut Reader<'_>,
    take: impl Fn(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Option<T>, DecodeError> {
    match reader.read::<u8>()? {
        NOTHING => Ok(None),
        SOMETHING => take(reader).map(Some),
        other => Err(DecodeError::Tag(other)),
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId};
    use proptest::collection::vec;
    use proptest::option;
    use proptest::prelude::*;

    use super::*;
    use crate::id::Vgp;
    use crate::refusal::Failure;
    use crate::value::tests::{carried, values};

    fn findings() -> impl Strategy<Value = Finding> {
        let vertices = || {
            (0..Vgp::COUNT, any::<u32>())
                .prop_map(|(vgp, node)| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node)))
        };
        let edges = vec((vertices(), option::of(carried())), 0..8);
        prop_oneof![
            vec(vertices(), 0..8).prop_map(|found| Ok(Found::Neighbors(found))),
            edges.prop_map(|found| Ok(Found::Edges(found))),
            any::<u32>().prop_map(|found| Ok(Found::Degree(found))),
            any::<(u32, u64)>().prop_map(|(next, bytes)| Ok(Found::Room { next, bytes })),
            vec((vertices(), any::<u16>(), vertices()), 0..8).prop_map(|found| {
                let ends = |(from, label, to)| Ends::new(from, EdgeLabel::new(label), to);
                Ok(Found::Incident(found.into_iter().map(ends).collect()))
            }),
            vec(option::of(carried()), 0..8).prop_map(|found| Ok(Found::Between(found))),
            option::of(values()).prop_map(|found| Ok(Found::Property(found))),
            vec((any::<u16>().prop_map(AnyProperty::new), values()), 0..8)
                .prop_map(|found| Ok(Found::Properties(found))),
            vec(any::<u16>().prop_map(NodeLabel::new), 0..8)
                .prop_map(|found| Ok(Found::Labels(found))),
            (0..Vgp::COUNT).prop_map(|vgp| Err(Refusal::Unheld(Vgp::new(vgp)))),
            (0..Vgp::COUNT).prop_map(|vgp| Err(Refusal::Failed {
                vgp: Vgp::new(vgp),
                failure: Failure::Missing,
            })),
        ]
    }

    proptest! {
        #[test]
        fn what_a_read_found_comes_back_as_it_went(finding in findings()) {
            let mut out = Vec::new();
            prop_assert!(encode(&finding, &mut out).is_ok(), "encoded");
            let mut reader = Reader::new(&out);
            prop_assert_eq!(decode(&mut reader), Ok(finding));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_or_fail_without_panicking(bytes in vec(any::<u8>(), 0..64)) {
            let _finding = decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn edges_told_one_by_one_are_counted() {
        let ends = Ends::new(
            GlobalVertexId::new(Vgp::new(1), NodeId::new(1)),
            EdgeLabel::new(1),
            GlobalVertexId::new(Vgp::new(1), NodeId::new(2)),
        );
        for (found, count) in [
            (Found::Neighbors(vec![ends.to(); 2]), 2),
            (Found::Edges(vec![(ends.to(), None); 3]), 3),
            (Found::Between(vec![None; 4]), 4),
            (Found::Incident(vec![ends; 5]), 5),
            (Found::Degree(7), 0),
            (Found::Labels(vec![NodeLabel::new(1)]), 0),
        ] {
            assert_eq!(found.edges(), count, "{found:?}");
        }
    }

    #[test]
    fn an_unknown_tag_is_refused() {
        assert_eq!(decode(&mut Reader::new(&[0])), Err(DecodeError::Tag(0)));
        let neither = [PROPERTY, 9];
        assert_eq!(decode(&mut Reader::new(&neither)), Err(DecodeError::Tag(9)));
    }

    proptest! {
        #[test]
        fn a_page_comes_back_as_it_went(
            found in vec((0..1_u32 << 21, any::<u32>()), 0..8),
        ) {
            let of = |(vgp, node)| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node));
            let page: Vec<_> = found.into_iter().map(of).collect();
            let mut out = Vec::new();
            prop_assert!(encode_page(&page, &mut out).is_ok(), "encoded");
            let mut reader = Reader::new(&out);
            prop_assert_eq!(decode_page(&mut reader), Ok(page));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_are_a_page_or_none(bytes in vec(any::<u8>(), 0..64)) {
            let _page = decode_page(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn each_vertex_has_its_own_ends() {
        let ends = [vec![1, 2], vec![], vec![3]];
        let ends = ends.map(|bits| bits.into_iter().map(GlobalVertexId::from_bits));
        let ends = ends.map(|ends| ends.collect::<Option<Vec<_>>>().unwrap());
        let mut fans = Fans::of(3);
        for some in &ends {
            fans.push(some.iter().copied());
        }
        assert_eq!(fans.each().collect::<Vec<_>>(), ends);
        assert_eq!(fans.others(), ends.concat());
        assert_eq!(fans.at(3), [], "there are three");
        let mut tried = Fans::of(3);
        for some in &ends {
            assert_eq!(
                tried.try_push(some.iter().copied().map(Ok::<_, ()>)),
                Ok(())
            );
        }
        assert_eq!(tried, fans);
        assert_eq!(tried.try_push([Err(7)]), Err(7));
    }
}
