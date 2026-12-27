//! A block as its author shows it to the others: with the names of the
//! sections of its batch, which its author sent them before, in place of
//! the sections.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::Digest;

use super::batch::{Batch, Section};
use super::{Block, BlockHeader, Signed, Unsound, Vertex};
use crate::committee::{Committee, Domain};
use crate::wire::{put_count, read_count};

/// A block without its commands, which it names by the sections they came
/// in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lean {
    signed: Signed,
    names: Vec<Digest>,
}

impl Lean {
    /// `block`, without its commands.
    #[must_use]
    pub fn of(block: &Block) -> Self {
        Self {
            signed: block.signed.clone(),
            names: block.batch.sections().iter().map(Section::name).collect(),
        }
    }

    /// What the consensus reads of it.
    #[must_use]
    pub const fn vertex(&self) -> &Vertex {
        &self.signed.vertex
    }

    /// Its header.
    #[must_use]
    pub const fn header(&self) -> &BlockHeader {
        &self.signed.vertex.header
    }

    /// The names of the sections its commands came in, in order.
    #[must_use]
    pub fn names(&self) -> &[Digest] {
        &self.names
    }

    /// The whole block, with the sections that `held` has of the names it
    /// is told: none, if it lacks one or they are more than a block
    /// carries. Whether they are the block's is for [`Block::verify`] to
    /// tell.
    #[must_use]
    pub fn whole(self, held: impl Fn(Digest) -> Option<Section>) -> Option<Block> {
        let Self { signed, names } = self;
        let sections: Option<Vec<Section>> = names.into_iter().map(held).collect();
        let batch = Batch::of(sections?)?;
        Some(Block { signed, batch })
    }

    /// Checks that its author, a member of `committee`, signed its header in
    /// `domain`.
    ///
    /// # Errors
    ///
    /// When the author is no member, or the signature is not its.
    pub fn check(&self, committee: &Committee, domain: Domain) -> Result<(), Unsound> {
        self.signed.check(committee, domain)
    }

    /// Writes the block as [`Block::encode`] does, but for the commands:
    /// for those, the count of its sections, `u32`, and the name of each.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.signed.encode(out)?;
        put_count(out, self.names.len())?;
        self.names
            .iter()
            .try_for_each(|name| out.write_all(name.as_bytes()))
    }

    /// Reads a block written by [`Lean::encode`].
    ///
    /// # Errors
    ///
    /// As for [`Block::decode`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let signed = Signed::decode(reader)?;
        let count = read_count(reader)?;
        let names = (0..count).map(|_| Ok(Digest::new(reader.read()?)));
        let names = names.collect::<Result<_, DecodeError>>()?;
        Ok(Self { signed, names })
    }
}
