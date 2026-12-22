//! What a read of a vertex's neighbors found, as it travels.
//!
//! ```text
//! found = 1 count u32 | vertex u64 * count | 2 refusal
//! ```
//!
//! `refusal` is as [`Answer`](crate::Answer) writes it.

use oleaph_codec::{DecodeError, Reader};

use crate::answer::Refusal;
use crate::id::GlobalVertexId;

const FOUND: u8 = 1;
const REFUSED: u8 = 2;

/// A read found more vertices than a `u32` counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a read found more vertices than a u32 counts")]
#[non_exhaustive]
pub struct TooManyVertices;

/// What a read of [`Neighbors`](crate::Neighbors) found: the vertices,
/// once for each edge, or why it read none.
pub type Neighboring = Result<Vec<GlobalVertexId>, Refusal>;

/// Appends what a read found, as the module docs write it.
///
/// # Errors
///
/// [`TooManyVertices`] when it found more than a `u32` counts;
/// nothing is appended then.
pub fn encode(found: &Neighboring, out: &mut Vec<u8>) -> Result<(), TooManyVertices> {
    match found {
        Ok(vertices) => {
            let count = u32::try_from(vertices.len()).map_err(|_| TooManyVertices)?;
            out.push(FOUND);
            out.extend_from_slice(&count.to_le_bytes());
            for vertex in vertices {
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
            }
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
/// know, [`DecodeError::Invalid`] for a vertex with a reserved bit set, and
/// [`DecodeError::Truncated`] when the input ends inside it.
pub fn decode(reader: &mut Reader<'_>) -> Result<Neighboring, DecodeError> {
    Ok(match reader.read::<u8>()? {
        FOUND => {
            let count = reader.read::<u32>()?;
            // Each vertex takes eight bytes, so a count the input
            // cannot hold fails before anything is reserved for it.
            let mut vertices = Vec::with_capacity(
                reader
                    .remaining()
                    .min(usize::try_from(count).unwrap_or(usize::MAX)),
            );
            for _ in 0..count {
                vertices.push(GlobalVertexId::decode(reader)?);
            }
            Ok(vertices)
        }
        REFUSED => Err(Refusal::decode(reader)?),
        other => return Err(DecodeError::Tag(other)),
    })
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use proptest::prelude::*;

    use super::*;
    use crate::answer::Failure;
    use crate::id::Vgp;

    fn found() -> impl Strategy<Value = Neighboring> {
        let vertices = (any::<u16>(), any::<u32>())
            .prop_map(|(vgp, node)| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node)));
        prop_oneof![
            proptest::collection::vec(vertices, 0..8).prop_map(Ok),
            any::<u16>().prop_map(|vgp| Err(Refusal::Unheld(Vgp::new(vgp)))),
            any::<u16>().prop_map(|vgp| Err(Refusal::Failed {
                vgp: Vgp::new(vgp),
                failure: Failure::Missing,
            })),
        ]
    }

    proptest! {
        #[test]
        fn what_a_read_found_comes_back_as_it_went(found in found()) {
            let mut out = Vec::new();
            prop_assert!(encode(&found, &mut out).is_ok(), "encoded");
            let mut reader = Reader::new(&out);
            prop_assert_eq!(decode(&mut reader), Ok(found));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_or_fail_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _found = decode(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn an_unknown_tag_is_refused() {
        assert_eq!(decode(&mut Reader::new(&[9])), Err(DecodeError::Tag(9)));
    }
}
