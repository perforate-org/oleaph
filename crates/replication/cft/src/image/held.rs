//! The leader's part: its image, offered and read a chunk at a time.

use std::io;

use super::footprint::Footprint;
use super::{CHUNKS, Chunk, Hash, Image, Next, Rest, SPANS, Span, Transfer, hash};
use crate::log::Base;
use crate::position::{Position, Term};

/// The bytes of chunks past which a leader's answer ends: the replica asks
/// again after the last. The leader's other mail waits behind them, so an
/// image of any size takes a bounded share of its memory and its time.
pub(super) const LOT: usize = 1 << 20;

/// The image a replica took or was sent, with the snapshot it stands for.
pub(crate) struct Held<I> {
    base: Base,
    image: I,
}

impl<I: Image> Held<I> {
    /// `image`, the machine's state where `base` ends.
    pub(crate) const fn new(base: Base, image: I) -> Self {
        Self { base, image }
    }

    /// About how many bytes it takes.
    pub(crate) fn size(&self) -> u64 {
        self.image.size()
    }

    /// The first chunk of `span`.
    pub(super) fn first(&self, span: &Span) -> io::Result<Option<Chunk>> {
        self.image.first(span)
    }

    /// Whether it stands for the snapshot ending at `at`.
    pub(crate) fn ends_at(&self, at: Position) -> bool {
        self.base.last() == at
    }

    /// Whether its machine's state had that footprint.
    pub(crate) fn is_like(&self, footprint: Footprint) -> bool {
        self.image.footprint() == footprint
    }

    /// The offer of it, from the leader of `term`.
    pub(crate) fn offer(&self, term: Term) -> io::Result<Transfer> {
        Ok(Transfer::Offer {
            term,
            base: self.base.clone(),
            footprint: self.image.footprint(),
            size: self.image.size(),
            parts: self.image.parts(SPANS.saturating_sub(1))?,
        })
    }

    /// The first chunks of `span`, from the leader of `term`, to a replica
    /// that `holds` some: about a [`LOT`].
    pub(crate) fn chunks(
        &self,
        term: Term,
        mut span: Span,
        holds: &[Hash],
    ) -> io::Result<Vec<Transfer>> {
        let at = self.base.last();
        let mut sent = Vec::new();
        let mut lot = Lot::new(holds);
        loop {
            let next = lot.next(self.image.first(&span)?);
            // An answer whose span is done needs no other after it.
            let ended = next
                .end()
                .is_none_or(|end| span.until.as_ref() == Some(end));
            let ends = ended || next.rest() == Rest::Waits;
            let end = next.end().unwrap_or(&span.after).clone();
            sent.push(Transfer::Chunk {
                term,
                at,
                after: std::mem::replace(&mut span.after, end),
                next,
            });
            if ends {
                return Ok(sent);
            }
        }
    }
}

/// An answer as it fills.
struct Lot<'a> {
    /// The chunks the replica has.
    holds: &'a [Hash],
    /// How many chunks may still go in.
    left: usize,
    /// The bytes that are in.
    bytes: usize,
}

impl<'a> Lot<'a> {
    const fn new(holds: &'a [Hash]) -> Self {
        Self {
            holds,
            left: CHUNKS,
            bytes: 0,
        }
    }

    /// Puts `chunk` in, by its hash if the replica has it, or that there is
    /// none.
    fn next(&mut self, chunk: Option<Chunk>) -> Next {
        let Some(chunk) = chunk else {
            return Next::Nothing;
        };
        self.left = self.left.saturating_sub(1);
        let hash = hash(&chunk.bytes);
        if self.holds.contains(&hash) {
            // The replica names more of what it has as it asks again.
            let last = self.holds.last() == Some(&hash);
            return Next::Known(
                chunk.end,
                hash,
                if last { Rest::Waits } else { self.rest() },
            );
        }
        self.bytes = self.bytes.saturating_add(chunk.bytes.len());
        Next::Chunk(chunk, self.rest())
    }

    /// Whether more goes in.
    const fn rest(&self) -> Rest {
        if self.left == 0 || self.bytes >= LOT {
            Rest::Waits
        } else {
            Rest::Comes
        }
    }
}
