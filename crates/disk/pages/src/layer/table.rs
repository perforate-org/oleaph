//! Where the blocks of a checkpoint file are.
//!
//! The blocks follow one another from the start of the file, so their
//! lengths tell where each is. They are in groups, each with where its first
//! block starts, so that one read of a group finds any block of it:
//!
//! ```text
//! start u64 | length u16 * 28
//! ```
//!
//! A length of 1 stands for a page of zeros, which has no block. No length
//! is 0: that is what a disk that lost a group reads as.

use std::ops::Range;

use oleaph_codec::{DecodeError, Reader};

/// How many blocks a group has.
const BLOCKS: usize = 28;
/// How many bytes a group takes: no page of the system's holds a part of one
/// if the first is at a multiple of this.
pub(super) const GROUP: usize = 64;
/// The length that stands for a page of zeros.
const ZEROS: u16 = 1;

/// Some blocks that follow one another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Group {
    start: u64,
    /// 0 where it has no block.
    lengths: [u16; BLOCKS],
}

impl Group {
    /// The one that `bytes` are.
    pub(super) fn read(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let mut group = Self {
            start: reader.read()?,
            lengths: [0; BLOCKS],
        };
        for length in &mut group.lengths {
            *length = reader.read()?;
        }
        reader.finish()?;
        Ok(group)
    }

    fn bytes(&self) -> impl Iterator<Item = u8> + '_ {
        let lengths = self.lengths.iter().flat_map(|length| length.to_le_bytes());
        self.start.to_le_bytes().into_iter().chain(lengths)
    }

    /// Where the block at `slot` of it is, which is empty for a page of zeros:
    /// `None` when it has none there.
    pub(super) fn block(&self, slot: usize) -> Option<Range<u64>> {
        let length = *self.lengths.get(slot).filter(|length| **length != 0)?;
        let start = self
            .start
            .checked_add(taken(self.lengths.iter().take(slot)))?;
        Some(start..start.checked_add(taken([length].iter()))?)
    }
}

/// How many bytes blocks of these `lengths` take.
fn taken<'a>(lengths: impl Iterator<Item = &'a u16>) -> u64 {
    lengths
        .filter(|length| **length != ZEROS)
        .map(|length| u64::from(*length))
        .sum()
}

/// The group that has the block at `position`, and the slot it has there.
pub(super) fn place(position: u64) -> Option<(u64, usize)> {
    let blocks = u64::try_from(BLOCKS).ok()?;
    let slot = usize::try_from(position.checked_rem(blocks)?).ok()?;
    Some((position.checked_div(blocks)?, slot))
}

/// How many bytes the groups of `count` blocks take.
pub(super) fn table_len(count: u64) -> Option<u64> {
    let groups = count.div_ceil(u64::try_from(BLOCKS).ok()?);
    groups.checked_mul(u64::try_from(GROUP).ok()?)
}

/// The groups of a file, one after another.
#[derive(Debug, Default)]
pub(super) struct Table(Vec<Group>);

impl Table {
    /// The one that `bytes` are, as [`Table::bytes`] gives them.
    pub(super) fn read(bytes: &[u8]) -> Result<Self, DecodeError> {
        let groups = bytes.chunks(GROUP).map(Group::read);
        groups.collect::<Result<_, _>>().map(Self)
    }

    pub(super) fn bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(Group::bytes).collect()
    }

    /// Where the block at `position` is, which is empty for a page of zeros:
    /// `None` when there is none.
    pub(super) fn block(&self, position: u64) -> Option<Range<u64>> {
        let (group, slot) = place(position)?;
        self.0.get(usize::try_from(group).ok()?)?.block(slot)
    }

    /// Adds a block that takes `len` bytes after the last: none for a page of
    /// zeros. `None` when a file holds no block so long.
    pub(super) fn push(&mut self, len: u64) -> Option<()> {
        let length = match u16::try_from(len).ok()? {
            0 => ZEROS,
            ZEROS => return None,
            length => length,
        };
        if let Some(group) = self.0.last_mut()
            && let Some(free) = group.lengths.iter_mut().find(|taken| **taken == 0)
        {
            *free = length;
            return Some(());
        }
        let start = self.0.last().map_or(Some(0), |group| {
            group.start.checked_add(taken(group.lengths.iter()))
        })?;
        let mut lengths = [0; BLOCKS];
        lengths[0] = length;
        self.0.push(Group { start, lengths });
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{GROUP, Group, Table, table_len};

    proptest! {
        #[test]
        fn blocks_are_found_where_they_were_put(
            lengths in prop::collection::vec(prop_oneof![Just(0_u64), 2_u64..4_101], 0..200),
        ) {
            let mut table = Table::default();
            for len in &lengths {
                table.push(*len).unwrap();
            }
            let bytes = table.bytes();
            let count = u64::try_from(lengths.len()).unwrap();
            prop_assert_eq!(table_len(count), u64::try_from(bytes.len()).ok());
            let back = Table::read(&bytes).unwrap();
            let mut at = 0_u64;
            for (position, len) in (0..).zip(&lengths) {
                let end = at.checked_add(*len).unwrap();
                prop_assert_eq!(back.block(position), Some(at..end));
                at = end;
            }
            prop_assert_eq!(back.block(count), None);
        }
    }

    #[test]
    fn a_group_that_was_lost_has_no_blocks() {
        let group = Group::read(&[0; GROUP]).unwrap();
        assert_eq!(group.block(0), None);
        assert!(Group::read(&[0; GROUP - 1]).is_err());
        assert!(Group::read(&[0; GROUP + 1]).is_err());
    }

    #[test]
    fn no_block_is_of_one_byte_or_longer_than_a_length_tells() {
        let mut table = Table::default();
        assert_eq!(table.push(1), None);
        assert_eq!(table.push(1 << 16), None);
        assert_eq!(table.block(0), None);
    }
}
