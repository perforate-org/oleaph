//! A read of which vertices there are, a page at a time.
//!
//! ```text
//! roster = labeled u8 (0 any | 1 label u16) | from u64 | through u16 | most u32
//! page   = count u32 | vertex u64 * count
//! ```

use std::num::TryFromIntError;
use std::ops::RangeInclusive;

use lara_graph::{NodeId, NodeLabel};
use oleaph_codec::{DecodeError, Reader};

use crate::id::{GlobalVertexId, Vgp};

const ANY: u8 = 0;
const LABELED: u8 = 1;

/// The vertices of the partitions from one to another, or those of them
/// that carry a label, ascending, no more than so many.
///
/// Unlike a [`GraphRead`](crate::GraphRead) it names no vertex, so one
/// shard answers it for as many partitions in a row as it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Roster {
    label: Option<NodeLabel>,
    from: GlobalVertexId,
    through: Vgp,
    most: u32,
}

impl Roster {
    /// The most vertices one finds.
    pub const MOST: u32 = 1 << 14;

    /// The vertices of `partitions` that carry `label`, or all of them with
    /// none: the first `most`, or [`Self::MOST`] when that is fewer.
    #[must_use]
    pub const fn new(label: Option<NodeLabel>, partitions: RangeInclusive<Vgp>, most: u32) -> Self {
        Self {
            label,
            from: partitions.start().first(),
            through: *partitions.end(),
            most: if most < Self::MOST { most } else { Self::MOST },
        }
    }

    /// The label the vertices carry, if it asks for one.
    #[must_use]
    pub const fn label(&self) -> Option<NodeLabel> {
        self.label
    }

    /// The partitions it reads: whoever answers it holds them all.
    #[must_use]
    pub const fn partitions(&self) -> RangeInclusive<Vgp> {
        self.from.vgp()..=self.through
    }

    /// As much of it as reads `partitions`: `None` when that is nothing.
    #[must_use]
    pub fn within(&self, partitions: &RangeInclusive<Vgp>) -> Option<Self> {
        let cut = Self {
            from: self.from.max(partitions.start().first()),
            through: self.through.min(*partitions.end()),
            ..*self
        };
        (cut.from.vgp() <= cut.through).then_some(cut)
    }

    /// What is left to read once it found `page`: `None` when that was all.
    #[must_use]
    pub fn rest(&self, page: &[GlobalVertexId]) -> Option<Self> {
        let full = u32::try_from(page.len()).is_ok_and(|found| found >= self.most);
        let from = page.last().filter(|_| full)?.next()?;
        (from.vgp() <= self.through).then_some(Self { from, ..*self })
    }

    /// The vertices it may find.
    pub(crate) fn vertices(&self) -> RangeInclusive<GlobalVertexId> {
        self.from..=GlobalVertexId::new(self.through, NodeId::new(u32::MAX))
    }

    /// How many it finds at most.
    pub(crate) fn most(&self) -> usize {
        usize::try_from(self.most).unwrap_or(usize::MAX)
    }

    /// Appends it as the module docs write it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        if let Some(label) = self.label {
            out.push(LABELED);
            out.extend_from_slice(&label.id().to_le_bytes());
        } else {
            out.push(ANY);
        }
        out.extend_from_slice(&self.from.to_bits().to_le_bytes());
        out.extend_from_slice(&self.through.get().to_le_bytes());
        out.extend_from_slice(&self.most.to_le_bytes());
    }

    /// Takes one off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] when it says neither that it asks for a label nor
    /// that it does not, [`DecodeError::Invalid`] for a vertex with a reserved
    /// bit set or more than [`Self::MOST`] vertices, and
    /// [`DecodeError::Truncated`] when the input ends inside it.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let label = match reader.read::<u8>()? {
            ANY => None,
            LABELED => Some(NodeLabel::new(reader.read::<u16>()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        let from = GlobalVertexId::decode(reader)?;
        let through = Vgp::new(reader.read::<u16>()?);
        let most = reader.read::<u32>()?;
        if most > Self::MOST {
            return Err(DecodeError::Invalid);
        }
        Ok(Self {
            label,
            from,
            through,
            most,
        })
    }
}

/// Appends the vertices a [`Roster`] found, as the module docs write them.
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

/// Takes the vertices a [`Roster`] found off the front of `reader`.
///
/// # Errors
///
/// [`DecodeError::Invalid`] for a vertex with a reserved bit set, and
/// [`DecodeError::Truncated`] when the input ends inside them.
pub fn decode_page(reader: &mut Reader<'_>) -> Result<Vec<GlobalVertexId>, DecodeError> {
    let count = reader.read::<u32>()?;
    (0..count).map(|_| GlobalVertexId::decode(reader)).collect()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const LAST: u32 = u32::MAX;

    fn vertex(vgp: u16, node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node))
    }

    fn partitions(first: u16, last: u16) -> RangeInclusive<Vgp> {
        Vgp::new(first)..=Vgp::new(last)
    }

    proptest! {
        #[test]
        fn a_roster_and_its_page_come_back_as_they_went(
            label in proptest::option::of(any::<u16>()),
            (first, last) in any::<(u16, u16)>(),
            most in any::<u32>(),
            found in proptest::collection::vec(any::<(u16, u32)>(), 0..8),
        ) {
            let roster = Roster::new(label.map(NodeLabel::new), partitions(first, last), most);
            let page: Vec<_> = found.into_iter().map(|(vgp, node)| vertex(vgp, node)).collect();
            let mut out = Vec::new();
            roster.encode(&mut out);
            prop_assert!(encode_page(&page, &mut out).is_ok(), "encoded");
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Roster::decode(&mut reader), Ok(roster));
            prop_assert_eq!(decode_page(&mut reader), Ok(page));
            prop_assert!(reader.finish().is_ok(), "read whole");
        }

        #[test]
        fn any_bytes_decode_or_fail_without_panicking(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _roster = Roster::decode(&mut Reader::new(&bytes));
            let _page = decode_page(&mut Reader::new(&bytes));
        }
    }

    #[test]
    fn what_is_left_begins_past_a_full_page() {
        let two = Roster::new(None, partitions(3, 4), 2);
        assert_eq!(two.vertices(), vertex(3, 0)..=vertex(4, LAST));
        assert_eq!(two.rest(&[vertex(3, 1)]), None, "a page that is not full");
        let rest = two.rest(&[vertex(3, 1), vertex(3, 7)]).unwrap_or(two);
        assert_eq!(rest.vertices(), vertex(3, 8)..=vertex(4, LAST));
        assert_eq!(rest.partitions(), partitions(3, 4));
        let next = two.rest(&[vertex(3, 1), vertex(3, LAST)]).unwrap_or(two);
        assert_eq!(next.partitions(), partitions(4, 4), "in the next partition");
        assert_eq!(two.rest(&[vertex(3, 1), vertex(4, LAST)]), None, "the last");
        let end = Roster::new(None, partitions(3, u16::MAX), 1);
        assert_eq!(end.rest(&[vertex(u16::MAX, LAST)]), None, "none past it");
        assert_eq!(Roster::new(None, partitions(3, 4), 0).rest(&[]), None);
    }

    #[test]
    fn one_is_cut_to_the_partitions_it_shares() {
        let label = Some(NodeLabel::new(5));
        let roster = |first, last| Roster::new(label, partitions(first, last), 2);
        let all = roster(3, 9);
        assert_eq!(all.within(&partitions(0, 5)), Some(roster(3, 5)));
        assert_eq!(all.within(&partitions(9, 12)), Some(roster(9, 9)));
        assert_eq!(all.within(&partitions(10, 12)), None, "past it");
        assert_eq!(all.within(&partitions(0, 2)), None, "before it");
        let rest = all.rest(&[vertex(3, 1), vertex(4, 7)]).unwrap_or(all);
        let cut = rest.within(&partitions(0, 4)).unwrap_or(all);
        assert_eq!(
            cut.vertices(),
            vertex(4, 8)..=vertex(4, LAST),
            "from where it stood"
        );
    }

    #[test]
    fn one_asks_for_no_more_than_the_most() {
        let all = Roster::new(None, partitions(0, 1), u32::MAX);
        assert_eq!(all, Roster::new(None, partitions(0, 1), Roster::MOST));
        let mut out = Vec::new();
        all.encode(&mut out);
        let most = out.len().saturating_sub(4);
        out.truncate(most);
        out.extend_from_slice(&Roster::MOST.saturating_add(1).to_le_bytes());
        assert_eq!(
            Roster::decode(&mut Reader::new(&out)),
            Err(DecodeError::Invalid)
        );
        assert_eq!(
            Roster::decode(&mut Reader::new(&[2])),
            Err(DecodeError::Tag(2))
        );
    }
}
