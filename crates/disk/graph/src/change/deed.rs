//! What a version did to the graph, for whoever keeps a copy of it
//! elsewhere.
//!
//! ```text
//! deed = 1 row | 2 gone vertex u64
//!      | 3 linked edge | 4 linked edge value | 5 unlinked edge | 6 unlinked edge value
//! edge = from u64 | label u16 | to u64
//! ```
//!
//! `row` is as [`Row`]'s module writes it, and `value` as [`EdgeValue`]'s.

use oleaph_codec::{DecodeError, Reader};

use crate::change::row::Row;
use crate::id::{Ends, GlobalVertexId};
use crate::value::EdgeValue;

const CHANGED: u8 = 1;
const GONE: u8 = 2;
const LINKED: u8 = 3;
const LINKED_CARRYING: u8 = 4;
const UNLINKED: u8 = 5;
const UNLINKED_CARRYING: u8 = 6;

/// One thing that a version did to the graph, whatever change it came of. A
/// copy to which those of each version are done in order ends up the same.
///
/// The shard that holds the vertex an edge leaves tells of the edge, and the
/// one that holds the other end does not: of all shards together, each edge is
/// told of once.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Deed {
    /// The vertex is as this, which was another or not there.
    Changed(Box<Row>),
    /// The vertex is gone, if it was there, after all its edges.
    Gone(GlobalVertexId),
    /// There is one more edge between these ends, which carries this.
    Linked(Ends, Option<EdgeValue>),
    /// There is one fewer that carries this.
    Unlinked(Ends, Option<EdgeValue>),
}

impl Deed {
    /// Appends it as the module docs write it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Changed(row) => {
                out.push(CHANGED);
                row.encode(out);
            }
            Self::Gone(vertex) => {
                out.push(GONE);
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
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
        Ok(match reader.read::<u8>()? {
            CHANGED => Self::Changed(Box::new(Row::decode(reader)?)),
            GONE => Self::Gone(GlobalVertexId::decode(reader)?),
            LINKED => Self::Linked(Ends::decode(reader)?, None),
            LINKED_CARRYING => {
                let ends = Ends::decode(reader)?;
                Self::Linked(ends, Some(EdgeValue::decode(reader)?))
            }
            UNLINKED => Self::Unlinked(Ends::decode(reader)?, None),
            UNLINKED_CARRYING => {
                let ends = Ends::decode(reader)?;
                Self::Unlinked(ends, Some(EdgeValue::decode(reader)?))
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
    use lara_graph::{EdgeLabel, NodeId, NodeLabel};
    use oleaph_codec::Reader;

    use super::Deed;
    use crate::change::row::Row;
    use crate::id::{Ends, GlobalVertexId, Vgp};
    use crate::value::{AnyProperty, EdgeValue, PropertyValue};

    #[test]
    fn each_reads_back() {
        let [one, two] = [1, 2].map(|node| GlobalVertexId::new(Vgp::new(3), NodeId::new(node)));
        let ends = Ends::new(one, EdgeLabel::new(9), two);
        let carried = EdgeValue::of(&7_u32).unwrap();
        let value = |of: i64| PropertyValue::of(&of).unwrap();
        let row = Row {
            vertex: one,
            labels: vec![NodeLabel::new(4), NodeLabel::new(5)],
            values: vec![
                (AnyProperty::new(1), value(-7)),
                (AnyProperty::new(6), value(8)),
            ],
        };
        let bare = Row {
            vertex: two,
            labels: Vec::new(),
            values: Vec::new(),
        };
        for deed in [
            Deed::Changed(Box::new(row)),
            Deed::Changed(Box::new(bare)),
            Deed::Gone(one),
            Deed::Linked(ends, None),
            Deed::Linked(ends, Some(carried)),
            Deed::Unlinked(ends, None),
            Deed::Unlinked(ends, Some(carried)),
        ] {
            let mut out = Vec::new();
            deed.encode(&mut out);
            for cut in 0..out.len() {
                let _short = Deed::decode(&mut Reader::new(&out[..cut])).unwrap_err();
            }
            let mut reader = Reader::new(&out);
            assert_eq!(Deed::decode(&mut reader), Ok(deed));
            assert_eq!(reader.finish(), Ok(()), "all of it");
        }
        assert!(Deed::decode(&mut Reader::new(&[9])).is_err());
    }
}
