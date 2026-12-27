//! How much one message carries of the blocks a member lacks.

use crate::vertex::{Batch, Payload, Vertex};

/// The most blocks one message carries, and the most it asks for by
/// name: what is beyond comes with the next.
pub const BURST: usize = 64;

/// How many bytes of commands the blocks of one message carry at most: 16
/// MiB, half of what a member's messages to another may take while they wait.
const LOAD: usize = Batch::LIMIT.saturating_mul(16);

/// The blocks of one message, as they are picked.
#[derive(Debug, Default)]
pub(super) struct Burst {
    blocks: usize,
    bytes: usize,
}

impl Burst {
    /// Whether `block` goes with those before: it is one of them if so.
    pub(super) fn takes(&mut self, block: &Vertex) -> bool {
        // Commands that travel apart from their block take no room.
        let bytes = match block.header().payload() {
            Payload::Inline(carried) => usize::try_from(carried.size()).unwrap_or(usize::MAX),
            Payload::Empty | Payload::External(_) => 0,
        };
        let bytes = self.bytes.saturating_add(bytes);
        let fits = self.blocks < BURST && bytes <= LOAD;
        if fits {
            self.blocks = self.blocks.saturating_add(1);
            self.bytes = bytes;
        }
        fits
    }

    /// Whether there may have been more blocks, which these left no room
    /// for.
    pub(super) const fn is_full(&self) -> bool {
        self.blocks == BURST || self.bytes > LOAD.saturating_sub(Batch::LIMIT)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;

    use super::{BURST, Burst, LOAD};
    use crate::dag::{
        Applied, Attested, Batch, Block, BlockHeader, Carried, Claims, Origin, Payload, Round,
    };
    use crate::fixture::{DOMAIN, key};
    use crate::view::{Epoch, Time};

    /// How many blocks of `payload` go with one message, and whether that is
    /// full then, and was with one less.
    fn count(payload: Payload) -> (usize, [bool; 2]) {
        let origin = Origin::new(NodeId::new(1), Epoch::FIRST, Round::new(1), Time::ZERO);
        let none = BTreeSet::new();
        let claims = Claims::new([]);
        let header = BlockHeader::new(
            origin,
            &none,
            claims,
            payload,
            Attested::new(Applied::NONE, Applied::NONE),
        );
        let block = Block::sign(&key(1), DOMAIN, header, none);
        let mut burst = Burst::default();
        let mut full = [false; 2];
        for _ in 0..=BURST {
            if burst.takes(block.vertex()) {
                full = [burst.is_full(), full[0]];
            }
        }
        (burst.blocks, full)
    }

    #[test]
    fn a_message_carries_so_many_blocks_and_bytes_at_most() {
        let of = |bytes: usize| Carried::new(u32::try_from(bytes).unwrap(), Digest::new([1; 32]));
        assert_eq!(LOAD, 16_777_216, "16 MiB");
        assert_eq!(count(Payload::Empty), (BURST, [true, false]));
        let long = Payload::External(of(Batch::LIMIT));
        assert_eq!(count(long).0, BURST, "they travel apart");
        let full = Payload::Inline(of(Batch::LIMIT));
        assert_eq!(count(full), (16, [true, false]));
        // A byte more would leave no room for the last.
        assert_eq!(count(Payload::Inline(of(LOAD >> 2))).0, 4);
        assert_eq!(count(Payload::Inline(of((LOAD >> 2) + 1))).0, 3);
    }
}
