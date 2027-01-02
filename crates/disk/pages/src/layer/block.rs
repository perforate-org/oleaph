//! A page as a file holds it.
//!
//! ```text
//! crc32c u32 | the page, packed as `oleaph_packed` says
//! ```
//!
//! The checksum is of the page's number and of what follows: the block of
//! one page, read where another is looked for, does not match.

use crate::PageId;
use crate::page::{Bytes, PAGE};

/// The checksum a block starts with.
const SUM: usize = 4;

/// The longest a block is: that of a page kept as it is.
pub(super) const LONGEST: usize = SUM + 1 + PAGE;

/// How pages are packed.
#[derive(Debug, Clone, Copy)]
pub(super) enum Packing {
    /// In little time, for a file that is merged soon.
    Quick,
    /// Into a third less, for a file that stays.
    Close,
}

impl Packing {
    /// The block of `page`, which is numbered `id`.
    pub(super) fn pack(self, id: PageId, page: &Bytes) -> Vec<u8> {
        let packed = match self {
            Self::Quick => oleaph_packed::pack(page),
            Self::Close => oleaph_packed::pack_close(page),
        };
        let mut block = checksum(id, &packed).to_le_bytes().to_vec();
        block.extend_from_slice(&packed);
        block
    }
}

/// The page numbered `id` that `block` holds: `None` when it is damaged.
pub(super) fn unpack(id: PageId, block: &[u8]) -> Option<Bytes> {
    let page = oleaph_packed::unpack(summed(id, block)?, PAGE).ok()?;
    Bytes::try_from(page).ok()
}

/// Whether `block` is that of the page numbered `id`, as it was written.
pub(super) fn is_whole(id: PageId, block: &[u8]) -> bool {
    summed(id, block).is_some()
}

/// What follows the checksum of `block`, if that matches.
fn summed(id: PageId, block: &[u8]) -> Option<&[u8]> {
    let (sum, rest) = block.split_first_chunk::<SUM>()?;
    (checksum(id, rest) == u32::from_le_bytes(*sum)).then_some(rest)
}

fn checksum(id: PageId, rest: &[u8]) -> u32 {
    crc32c::crc32c_append(crc32c::crc32c(&id.get().to_le_bytes()), rest)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{LONGEST, Packing, checksum, is_whole, unpack};
    use crate::PageId;
    use crate::page::{Bytes, PAGE};

    const ID: PageId = PageId::new(7);

    /// The block of `id` that holds `bytes`.
    fn block(id: PageId, bytes: &[u8]) -> Vec<u8> {
        let rest = oleaph_packed::pack(bytes);
        [&checksum(id, &rest).to_le_bytes()[..], &rest].concat()
    }

    #[test]
    fn a_page_that_does_not_pack_takes_the_longest_block() {
        let mut state = 1_u64;
        let noise: Bytes = std::array::from_fn(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            state.to_le_bytes()[7]
        });
        for packing in [Packing::Quick, Packing::Close] {
            let whole = packing.pack(ID, &noise);
            assert_eq!(whole.len(), LONGEST);
            assert_eq!(unpack(ID, &whole), Some(noise));
        }
    }

    #[test]
    fn a_block_is_of_its_page_alone() {
        let page = [3; PAGE];
        assert_eq!(unpack(ID, &block(ID, &page)), Some(page));
        let other = block(PageId::new(8), &page);
        assert!(!is_whole(ID, &other));
        assert_eq!(unpack(ID, &other), None, "of another page");
        assert_eq!(unpack(ID, &other[..3]), None, "no checksum");
        assert_eq!(unpack(ID, &block(ID, &page[1..])), None, "short");
    }

    proptest! {
        #[test]
        fn a_page_comes_back_as_it_was_and_damage_shows(
            bytes in prop::collection::vec(0_u8..6, PAGE),
            at in any::<prop::sample::Index>(),
            bit in 0_u32..8,
            packing in prop::sample::select(vec![Packing::Quick, Packing::Close]),
        ) {
            let page = Bytes::try_from(bytes).unwrap();
            let mut block = packing.pack(ID, &page);
            prop_assert!(block.len() < LONGEST);
            prop_assert!(is_whole(ID, &block));
            prop_assert_eq!(unpack(ID, &block), Some(page));
            let at = at.index(block.len());
            block[at] ^= 1 << bit;
            prop_assert!(!is_whole(ID, &block));
            prop_assert_eq!(unpack(ID, &block), None);
        }
    }
}
