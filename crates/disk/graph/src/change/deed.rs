//! What a version did to the graph, for whoever keeps a copy of it
//! elsewhere.
//!
//! ```text
//! deed = 1 added vertex u64 | 2 gone vertex u64
//!      | 3 labeled vertex u64 label u16 | 4 unlabeled vertex u64 label u16
//!      | 5 valued vertex u64 property u16 value | 6 valueless vertex u64 property u16
//!      | 7 linked edge | 8 linked edge value | 9 unlinked edge | 10 unlinked edge value
//! edge = from u64 | label u16 | to u64
//! ```
//!
//! `value` is as [`PropertyValue`]'s and [`EdgeValue`]'s module writes it.

use lara_graph::NodeLabel;
use oleaph_codec::{DecodeError, Reader};

use crate::id::{Ends, GlobalVertexId};
use crate::value::{EdgeValue, PropertyValue};

const ADDED: u8 = 1;
const GONE: u8 = 2;
const LABELED: u8 = 3;
const UNLABELED: u8 = 4;
const VALUED: u8 = 5;
const VALUELESS: u8 = 6;
const LINKED: u8 = 7;
const LINKED_CARRYING: u8 = 8;
const UNLINKED: u8 = 9;
const UNLINKED_CARRYING: u8 = 10;

/// One thing that a version did to the graph, whatever change it came of. A
/// copy to which those of each version are done in order ends up the same.
///
/// The shard that holds the vertex an edge leaves tells of the edge, and the
/// one that holds the other end does not: of all shards together, each edge is
/// told of once.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Deed {
    /// The vertex was added, without any label.
    Added(GlobalVertexId),
    /// The vertex is gone, after all it had.
    Gone(GlobalVertexId),
    /// The vertex has the label.
    Labeled(GlobalVertexId, NodeLabel),
    /// The vertex has the label no more.
    Unlabeled(GlobalVertexId, NodeLabel),
    /// What the vertex has under the property of this number, if anything.
    Valued(GlobalVertexId, u16, Option<PropertyValue>),
    /// There is one more edge between these ends, which carries this.
    Linked(Ends, Option<EdgeValue>),
    /// There is one fewer that carries this.
    Unlinked(Ends, Option<EdgeValue>),
}

impl Deed {
    /// Appends it as the module docs write it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let mut at = |tag: u8, vertex: &GlobalVertexId, what: Option<u16>| {
            out.push(tag);
            out.extend_from_slice(&vertex.to_bits().to_le_bytes());
            out.extend(what.into_iter().flat_map(u16::to_le_bytes));
        };
        match self {
            Self::Added(vertex) => at(ADDED, vertex, None),
            Self::Gone(vertex) => at(GONE, vertex, None),
            Self::Labeled(vertex, label) => at(LABELED, vertex, Some(label.id())),
            Self::Unlabeled(vertex, label) => at(UNLABELED, vertex, Some(label.id())),
            Self::Valued(vertex, property, None) => at(VALUELESS, vertex, Some(*property)),
            Self::Valued(vertex, property, Some(value)) => {
                at(VALUED, vertex, Some(*property));
                value.encode(out);
            }
            Self::Linked(ends, value) => put_edge(out, [LINKED, LINKED_CARRYING], *ends, *value),
            Self::Unlinked(ends, value) => {
                put_edge(out, [UNLINKED, UNLINKED_CARRYING], *ends, *value);
            }
        }
    }

    /// Takes one, as [`Self::encode`] wrote it, off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read::<u8>()?;
        if matches!(tag, LINKED | LINKED_CARRYING | UNLINKED | UNLINKED_CARRYING) {
            let ends = Ends::decode(reader)?;
            return Ok(match tag {
                LINKED => Self::Linked(ends, None),
                LINKED_CARRYING => Self::Linked(ends, Some(EdgeValue::decode(reader)?)),
                UNLINKED => Self::Unlinked(ends, None),
                _ => Self::Unlinked(ends, Some(EdgeValue::decode(reader)?)),
            });
        }
        let vertex = GlobalVertexId::decode(reader)?;
        Ok(match tag {
            ADDED => Self::Added(vertex),
            GONE => Self::Gone(vertex),
            LABELED => Self::Labeled(vertex, NodeLabel::new(reader.read()?)),
            UNLABELED => Self::Unlabeled(vertex, NodeLabel::new(reader.read()?)),
            VALUELESS => Self::Valued(vertex, reader.read()?, None),
            VALUED => {
                let property = reader.read()?;
                Self::Valued(vertex, property, Some(PropertyValue::decode(reader)?))
            }
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// Appends an edge by the first of `tags`, or by the other and what it carries.
fn put_edge(out: &mut Vec<u8>, tags: [u8; 2], ends: Ends, value: Option<EdgeValue>) {
    let [bare, carrying] = tags;
    out.push(if value.is_some() { carrying } else { bare });
    ends.encode(out);
    if let Some(value) = value {
        value.encode(out);
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeLabel};
    use oleaph_codec::Reader;

    use super::Deed;
    use crate::id::{Ends, GlobalVertexId, Vgp};
    use crate::value::{EdgeValue, PropertyValue};

    #[test]
    fn each_reads_back() {
        let [one, two] = [1, 2].map(|node| GlobalVertexId::new(Vgp::new(3), node));
        let ends = Ends::new(one, EdgeLabel::new(9), two);
        let (carried, value) = (EdgeValue::of(&7_u32), PropertyValue::of(&-7_i64));
        for deed in [
            Deed::Added(one),
            Deed::Gone(one),
            Deed::Labeled(one, NodeLabel::new(4)),
            Deed::Unlabeled(one, NodeLabel::new(4)),
            Deed::Valued(one, 5, None),
            Deed::Valued(one, 5, Some(value.unwrap())),
            Deed::Linked(ends, None),
            Deed::Linked(ends, carried.ok()),
            Deed::Unlinked(ends, None),
            Deed::Unlinked(ends, carried.ok()),
        ] {
            let mut out = Vec::new();
            deed.encode(&mut out);
            let mut reader = Reader::new(&out);
            assert_eq!(Deed::decode(&mut reader), Ok(deed));
            assert_eq!(reader.finish(), Ok(()), "all of it");
        }
        let unknown = [[11].as_slice(), &one.to_bits().to_le_bytes()].concat();
        assert!(Deed::decode(&mut Reader::new(&unknown)).is_err());
    }
}
