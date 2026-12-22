//! The chunks of a state at a checkpoint, as they are handed over to be
//! kept: one the state held at the checkpoint before is named, not
//! written again.

use std::io;

use crate::checkpoint::ChunkHash;

/// One chunk of a state at a checkpoint, as the replica hands it over to
/// be kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    /// Cut afresh, with its hash: the store may lack it.
    Fresh(ChunkHash, Vec<u8>),
    /// The chunk of this hash, which the state at the replica's last
    /// checkpoint holds, and so the store too.
    Kept(ChunkHash),
}

impl Piece {
    /// `bytes`, cut afresh.
    pub(crate) fn fresh(bytes: Vec<u8>) -> Self {
        Self::Fresh(ChunkHash::of(&bytes), bytes)
    }

    /// The hash of the chunk.
    pub(crate) const fn hash(&self) -> ChunkHash {
        match self {
            Self::Fresh(hash, _) | Self::Kept(hash) => *hash,
        }
    }
}

/// Entries that are only ever added, in the order they came, cut into
/// chunks as they come: a chunk is full once it holds [`Roll::FULL`]
/// bytes, and never changes after. A checkpoint hands over the chunks
/// filled since the last and the one being filled, however many there
/// are before.
#[derive(Debug, Clone, Default)]
pub(crate) struct Roll {
    /// The full chunks: the bytes of those no checkpoint handed over yet.
    full: Vec<Piece>,
    /// The entries after them.
    open: Vec<u8>,
}

impl Roll {
    /// How many bytes fill a chunk.
    pub(crate) const FULL: usize = 1024 * 1024;

    /// Adds the entry `write` writes.
    ///
    /// # Errors
    ///
    /// When `write` fails: nothing is added then.
    pub(crate) fn push(
        &mut self,
        write: impl FnOnce(&mut Vec<u8>) -> io::Result<()>,
    ) -> io::Result<()> {
        let before = self.open.len();
        let written = write(&mut self.open);
        if written.is_err() {
            self.open.truncate(before);
        }
        if self.open.len() >= Self::FULL {
            self.full.push(Piece::fresh(std::mem::take(&mut self.open)));
        }
        written
    }

    /// Its chunks, in order, for a checkpoint: from now on the store has
    /// the full ones.
    pub(crate) fn cut(&mut self) -> Vec<Piece> {
        let full = self.full.iter_mut();
        let mut pieces: Vec<Piece> = full
            .map(|piece| {
                let kept = Piece::Kept(piece.hash());
                std::mem::replace(piece, kept)
            })
            .collect();
        if !self.open.is_empty() {
            pieces.push(Piece::fresh(self.open.clone()));
        }
        pieces
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::{Piece, Roll};

    fn push(roll: &mut Roll, fill: u8, len: usize) {
        roll.push(|out| {
            out.extend(std::iter::repeat_n(fill, len));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_checkpoint_hands_a_full_chunk_over_once_and_the_open_one_each_time() {
        let mut roll = Roll::default();
        assert_eq!(roll.cut(), [], "none of nothing");
        push(&mut roll, 1, Roll::FULL - 1);
        for _ in 0..2 {
            let pieces = roll.cut();
            assert_eq!(
                pieces,
                [Piece::fresh(vec![1; Roll::FULL - 1])],
                "it may grow"
            );
        }
        push(&mut roll, 1, 1);
        push(&mut roll, 2, 3);
        let full = Piece::fresh(vec![1; Roll::FULL]);
        let open = Piece::fresh(vec![2; 3]);
        assert_eq!(roll.cut(), [full.clone(), open.clone()]);
        assert_eq!(roll.cut(), [Piece::Kept(full.hash()), open]);
    }

    #[test]
    fn an_entry_that_does_not_encode_leaves_nothing() {
        let mut roll = Roll::default();
        push(&mut roll, 1, 2);
        let failed = roll.push(|out| {
            out.push(9);
            Err(io::Error::other("no"))
        });
        assert!(failed.is_err());
        assert_eq!(roll.cut(), [Piece::fresh(vec![1; 2])]);
    }
}
