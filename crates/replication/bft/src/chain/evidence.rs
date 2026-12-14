//! Proof that a proposer equivocated: its seals of two blocks in one
//! view.
//!
//! A member holds one rank in a view, and proposes one block there. Two
//! blocks it sealed in one view show it broke the protocol, whichever of
//! them the chain decided. The decided blocks carry the proof, as an
//! [`Order::Equivocate`](crate::Order::Equivocate), so that every replica
//! counts the member's turn of that view missed alike, and draws it to
//! propose no more for a while, even when the block decided there is its
//! own.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use crate::chain::vote::{BlockId, Introductions, Seal};
use crate::committee::{Committee, Domain};
use crate::rejection::Rejection;
use crate::view::View;
use crate::wire::{put_view, read_view};

/// One proposer's seals of two blocks in one view: the block with the
/// lesser id first, so that the same two seals make the same bytes
/// whoever puts them together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Equivocation {
    view: View,
    first: (BlockId, Seal),
    second: (BlockId, Seal),
}

impl Equivocation {
    /// The proof that the two seals, of blocks of `view`, give: or `None`
    /// unless one proposer sealed both, and the blocks differ.
    #[must_use]
    pub fn new(view: View, one: (BlockId, Seal), other: (BlockId, Seal)) -> Option<Self> {
        let (first, second) = if one.0 < other.0 {
            (one, other)
        } else {
            (other, one)
        };
        (first.0 != second.0 && first.1.proposer() == second.1.proposer()).then_some(Self {
            view,
            first,
            second,
        })
    }

    /// The view it equivocated in.
    #[must_use]
    pub const fn view(&self) -> View {
        self.view
    }

    /// Who equivocated.
    #[must_use]
    pub const fn proposer(&self) -> NodeId {
        self.first.1.proposer()
    }

    /// Checks that the proposer, a member of `committee`, signed both
    /// blocks as its proposals in the view.
    ///
    /// # Errors
    ///
    /// As [`Seal::check`] fails for either.
    pub fn verify(
        &self,
        committee: &Committee,
        introductions: &Introductions,
        domain: Domain,
    ) -> Result<(), Rejection> {
        for (block, seal) in [&self.first, &self.second] {
            seal.check(committee, introductions, domain, (self.view, *block))?;
        }
        Ok(())
    }

    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_view(out, self.view)?;
        for (block, seal) in [&self.first, &self.second] {
            block.encode(out)?;
            seal.encode(out)?;
        }
        Ok(())
    }

    /// Reads what [`Equivocation::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or do not hold two blocks in order that
    /// one proposer sealed.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let view = read_view(reader)?;
        let first = (BlockId::decode(reader)?, Seal::decode(reader)?);
        let second = (BlockId::decode(reader)?, Seal::decode(reader)?);
        if first.0 >= second.0 {
            return Err(DecodeError::Invalid);
        }
        Self::new(view, first, second).ok_or(DecodeError::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_consensus::NodeId;

    use super::Equivocation;
    use crate::chain::vote::{BlockId, Introductions, Seal};
    use crate::fixture::{DOMAIN, committee, key};
    use crate::rejection::Rejection;
    use crate::view::View;

    /// `node`'s seal of the block `id` in view 3.
    fn sealed(node: u64, id: u8) -> (BlockId, Seal) {
        let block = BlockId::new([id; 32]);
        let seal = Seal::sign(&key(node), DOMAIN, NodeId::new(node), (View::new(3), block));
        (block, seal)
    }

    fn bytes(proof: &Equivocation) -> Vec<u8> {
        let mut out = Vec::new();
        proof.encode(&mut out).unwrap();
        out
    }

    fn decoded(bytes: &[u8]) -> Result<Equivocation, DecodeError> {
        let mut reader = Reader::new(bytes);
        let proof = Equivocation::decode(&mut reader)?;
        reader.finish()?;
        Ok(proof)
    }

    #[test]
    fn two_blocks_one_proposer_sealed_in_a_view_prove_it_equivocated() {
        let proof = Equivocation::new(View::new(3), sealed(2, 1), sealed(2, 2)).unwrap();
        assert_eq!(
            (proof.view(), proof.proposer()),
            (View::new(3), NodeId::new(2))
        );
        let known = Introductions::default();
        assert_eq!(proof.verify(&committee(), &known, DOMAIN), Ok(()));
        let swapped = Equivocation::new(View::new(3), sealed(2, 2), sealed(2, 1)).unwrap();
        assert_eq!(bytes(&swapped), bytes(&proof), "the same bytes either way");
        assert_eq!(decoded(&bytes(&proof)), Ok(proof), "round trip");
    }

    #[test]
    fn one_block_or_two_proposers_prove_nothing() {
        let view = View::new(3);
        assert_eq!(
            Equivocation::new(view, sealed(2, 1), sealed(2, 1)),
            None,
            "one block"
        );
        assert_eq!(
            Equivocation::new(view, sealed(2, 1), sealed(3, 2)),
            None,
            "two proposers"
        );
    }

    #[test]
    fn a_proof_of_another_view_or_by_a_stranger_does_not_verify() {
        let known = Introductions::default();
        let elsewhere = Equivocation::new(View::new(4), sealed(2, 1), sealed(2, 2)).unwrap();
        assert!(matches!(
            elsewhere.verify(&committee(), &known, DOMAIN),
            Err(Rejection::Forged(_))
        ));
        let stranger = Equivocation::new(View::new(3), sealed(9, 1), sealed(9, 2)).unwrap();
        assert_eq!(
            stranger.verify(&committee(), &known, DOMAIN),
            Err(Rejection::Stranger(NodeId::new(9)))
        );
    }

    #[test]
    fn bytes_out_of_order_or_of_two_proposers_do_not_decode() {
        let proof = Equivocation::new(View::new(3), sealed(2, 1), sealed(2, 2)).unwrap();
        let mut out = Vec::new();
        crate::wire::put_view(&mut out, View::new(3)).unwrap();
        for (block, seal) in [sealed(2, 2), sealed(2, 1)] {
            block.encode(&mut out).unwrap();
            seal.encode(&mut out).unwrap();
        }
        assert_eq!(decoded(&out), Err(DecodeError::Invalid), "out of order");
        let mut mixed = Vec::new();
        crate::wire::put_view(&mut mixed, View::new(3)).unwrap();
        for (block, seal) in [sealed(2, 1), sealed(3, 2)] {
            block.encode(&mut mixed).unwrap();
            seal.encode(&mut mixed).unwrap();
        }
        assert_eq!(decoded(&mixed), Err(DecodeError::Invalid), "two proposers");
        let full = bytes(&proof);
        assert!(decoded(&full[..full.len() - 1]).is_err(), "cut short");
    }
}
