//! Random values that a committee makes together, and that none of its
//! members knows, steers or holds back.
//!
//! A member [deals](Deal) many secrets at once. It cuts each into
//! [shares](Share), one for each member, of which `f` say nothing of the
//! secret and `f + 1` make it, and hands every member its [`Hand`] of them. One
//! hash over all of them, the [`Root`], goes into the ledger, so that nobody
//! can change a share afterwards. Which dealers count is settled in the ledger
//! too, before anything is asked of them: `f + 1` of them, so that one at least
//! is honest.
//!
//! To [open] a secret, `f + 1` members show their shares of it. Whoever opens
//! it makes all the other shares from those, and the root over them. A dealer
//! whose shares do not fit one secret is found out so by everyone alike,
//! whoever's shares they have, and its secret counts as none.
//!
//! What the ledger says of the deals is a [`Draws`], and what a member does for
//! them, with the heights that wait for their values, is its [`Dealer`]. They
//! sign nothing and send nothing: whoever runs them does.
//!
//! The scheme is Shamir's secret sharing over bytes under a hash tree, as in
//! `HashRand` ([ePrint 2023/1755](https://eprint.iacr.org/2023/1755)). It rests
//! on hashing alone, which a quantum computer does not break. The protocol
//! around it is `specs/beacon/beacon.qnt`.

mod dealer;
mod draws;
mod field;
mod hand;
mod hands;
mod open;
mod sitting;
mod talk;
mod tree;
mod wire;

pub use dealer::{Answer, Dealer, Duties, HANDS};
pub use draws::{Draws, Taken, Word};
pub use hand::{Deal, Hand, Place, Seat, Share};
pub use open::{Opened, Value, open};
pub use sitting::Sitting;
pub use talk::Talk;
pub use tree::Root;

#[cfg(test)]
mod fixture {
    //! What the tests deal, and among whom.

    use oleaph_consensus::{NodeId, Tolerance};
    use oleaph_crypto::merkle::Digest;

    use crate::hand::{Deal, Hand};
    use crate::sitting::Sitting;
    use crate::tree::Root;

    pub(crate) fn node(id: u64) -> NodeId {
        NodeId::new(id)
    }

    /// The members 1 to 4.
    pub(crate) fn sitting() -> Sitting {
        let members = (1..=4).map(node).collect();
        Sitting::new(Digest::new([4; 32]), members, Tolerance::of(4).unwrap())
    }

    /// A deal among `members`, of bytes that look random, which `seed` picks.
    pub(crate) fn drawn(seed: u64, members: usize) -> Deal {
        let mut state = seed;
        let tolerance = Tolerance::of(members).unwrap();
        let deal = Deal::draw(tolerance, |bytes| {
            for byte in bytes {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                *byte = state.to_le_bytes()[7];
            }
            Some(())
        });
        deal.unwrap()
    }

    /// A deal among [`sitting`]: its root, and each member's shares.
    pub(crate) fn dealt(seed: u64) -> (Root, Vec<Hand>) {
        let deal = drawn(seed, 4);
        (deal.root(), deal.into_hands())
    }
}
