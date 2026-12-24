//! How a committee hands a shard over to the next.
//!
//! An epoch ends at the height whose commands hold the first change a
//! quorum of its committee consents to
//! ([`ChangeCertificate`](crate::ChangeCertificate)), and a quorum of it
//! says so ([`Closing`](super::Closing)). The committee the change names goes on from the ledger at that height,
//! in a domain of its own and with a DAG of its own, led by the members
//! that helped the ended epoch's ledger on most ([`Scores`]).

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Peer};
use oleaph_crypto::{SigningKey, VerifyingKey};

use super::Config;
use crate::checkpoint::Succession;
use crate::committee::Vouchers;
use crate::dag::ledger::Scores;
use crate::rejection::Rejection;
use crate::view::Epoch;

/// The epoch a committee starts after another ended, and what the
/// ended one leaves it: its word that it ended so, and the votes its
/// members gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handover {
    succession: Succession,
    vouchers: Vouchers,
    scores: Scores,
}

impl Handover {
    /// The epoch `succession` starts after the one `from`'s member sits
    /// in, or after those `between` starts from there on, in order. The
    /// sub-DAGs of the epoch before, up to the one that committed the
    /// change, gave `scores`.
    ///
    /// # Errors
    ///
    /// As [`Succession::verify`]: no quorum of a committee closed its
    /// epoch so.
    pub fn after(
        from: &Config,
        between: &[Succession],
        succession: &Succession,
        scores: Scores,
    ) -> Result<Self, Rejection> {
        let (epoch, vouchers) = Succession::chain(&from.vouchers, from.epoch, between)?;
        let vouchers = succession.follow(&vouchers, epoch)?;
        Ok(Self {
            succession: succession.clone(),
            vouchers,
            scores,
        })
    }

    /// The epoch.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.succession.epoch()
    }

    /// Where the members of the epoch's committee are.
    pub fn peers(&self) -> impl Iterator<Item = (NodeId, Peer)> + '_ {
        self.succession.peers()
    }

    /// How the epoch began: what shows whoever believes the committee
    /// before who decides next.
    #[must_use]
    pub fn succession(&self) -> Succession {
        self.succession.clone()
    }

    /// Whether `node` sits in the epoch's committee.
    #[must_use]
    pub fn seats(&self, node: NodeId) -> bool {
        self.key(node).is_some()
    }

    /// The key the epoch's committee knows `node` by, if it holds it.
    #[must_use]
    pub fn key(&self, node: NodeId) -> Option<&VerifyingKey> {
        self.vouchers.committee().key(node)
    }

    /// `member` in the epoch: in its committee, where it votes with `key`,
    /// led as the votes of the epoch before have it.
    #[must_use]
    pub fn seat(&self, member: Config, key: Option<SigningKey>) -> Config {
        let mut next = member;
        next.vouchers = self.vouchers.clone();
        next.epoch = self.epoch();
        next.voting(key).led_after(&self.scores)
    }

    /// Writes the succession, who vouches for the shard in its epoch, and
    /// the votes.
    ///
    /// # Errors
    ///
    /// When `out` takes no more, or a part is too long for its count.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.succession.encode(out)?;
        self.vouchers.encode(out)?;
        self.scores.encode(out)
    }

    /// Reads what [`Handover::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or a part does not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let succession = Succession::decode(reader)?;
        let vouchers = Vouchers::decode(reader)?;
        let scores = Scores::decode(reader)?;
        Ok(Self {
            succession,
            vouchers,
            scores,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_consensus::NodeId;

    use super::Handover;
    use crate::checkpoint::Succession;
    use crate::dag::{Config, Round, Scores};
    use crate::fixture::{closed_in, closed_to, key, key_in, vouchers};
    use crate::rejection::Rejection;
    use crate::view::Epoch;

    fn member(node: u64) -> Config {
        Config::new(NodeId::new(node), key(node), vouchers(), Epoch::FIRST)
    }

    #[test]
    fn a_handover_is_to_the_committee_the_one_before_closed_with() {
        let change = closed_to(1, &[1, 2, 3]);
        let handover = Handover::after(&member(1), &[], &change, Scores::default()).unwrap();
        assert_eq!(handover.epoch(), Epoch::new(1));
        assert!(handover.seats(NodeId::new(3)));
        assert!(!handover.seats(NodeId::new(4)));
        // The next committee signs in a domain of its own, and its
        // members sit in the epoch.
        let seated = handover.seat(member(2), Some(key_in(1, 2)));
        assert_eq!(seated.epoch(), Epoch::new(1));
        assert_eq!(seated.node(), NodeId::new(2));
        assert_eq!(
            seated.vouchers(),
            &change.follow(&vouchers(), Epoch::FIRST).unwrap()
        );
        assert_ne!(seated.vouchers().domain(), vouchers().domain());
        // Not to the epoch after the next, nor on the word of another
        // domain's signers.
        let far = Handover::after(
            &member(1),
            &[],
            &closed_to(2, &[1, 2, 3]),
            Scores::default(),
        );
        assert_eq!(far, Err(Rejection::OtherEpoch(Epoch::new(2), Epoch::FIRST)));
        let other = closed_in(seated.vouchers().domain(), 1, &[1, 2, 3], &[1, 2, 3]);
        assert!(Handover::after(&member(1), &[], &other, Scores::default()).is_err());
        // The one after that follows it in turn.
        let second = closed_in(seated.vouchers().domain(), 2, &[1, 2, 3], &[1, 2, 3]);
        let after = Handover::after(&seated, &[], &second, Scores::default()).unwrap();
        assert_eq!(after.epoch(), Epoch::new(2));
        // One that is behind goes there at once, by the chain of both, and
        // by no part of that.
        let led = |between: &[Succession]| {
            Handover::after(&member(1), between, &second, Scores::default())
        };
        assert_eq!(led(std::slice::from_ref(&change)), Ok(after));
        assert!(led(&[]).is_err());
    }

    #[test]
    fn the_members_that_voted_most_lead_the_next_epoch() {
        // All but one member gave votes.
        let without = |idle: u64| {
            let mut votes = 3_u32.to_le_bytes().to_vec();
            for member in (1..=4_u64).filter(|member| *member != idle) {
                votes.extend(member.to_le_bytes());
                votes.extend(9_u64.to_le_bytes());
            }
            let scores = Scores::decode(&mut Reader::new(&votes)).unwrap();
            let change = closed_to(1, &[1, 2, 3, 4]);
            let rota = Handover::after(&member(1), &[], &change, scores).unwrap();
            let rota = rota.seat(member(1), None).rota;
            let leads =
                |node| (1..=8).any(|round| rota.leads(NodeId::new(node), Round::new(round)));
            (1..=4).filter(|node| leads(*node)).collect::<Vec<u64>>()
        };
        assert_eq!(without(4), [1, 2, 3]);
        assert_eq!(without(1), [2, 3, 4]);
    }

    #[test]
    fn a_handover_reads_back_as_it_was_written() {
        let change = closed_to(1, &[1, 2, 3, 4]);
        let handover = Handover::after(&member(1), &[], &change, Scores::default()).unwrap();
        let mut bytes = Vec::new();
        handover.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Handover::decode(&mut reader), Ok(handover));
        assert_eq!(reader.remaining(), 0);
        for cut in 0..bytes.len() {
            assert!(Handover::decode(&mut Reader::new(&bytes[..cut])).is_err());
        }
    }
}
