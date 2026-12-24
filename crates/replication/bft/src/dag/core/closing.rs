//! How a member sits in an epoch, and leaves it once it ended.
//!
//! A committee's keys count for one epoch, but a client that was away may
//! know a committee whose epoch ended long ago, and whose keys have come
//! into other hands since: more than `f` of them would vouch for any
//! state. So a member that sits in an epoch says so when asked, signed
//! with the time ([`Presence`]), and none does once it closed the epoch: of
//! a committee that ended its epoch, no quorum says it any more.
//!
//! A committee may consent to more changes than the one it makes, so its
//! consent does not show which epoch follows. A member that applied the
//! change makes no block of the epoch after it: it signs that the epoch
//! ended so, and waits until a quorum of the committee did. Their word is
//! what it shows anyone who still believes that committee, and only on it
//! does it go on to the next epoch, for the committee can decide nothing
//! more by then (`specs/tenure/tenure.qnt`).

use std::io::{self, Write};
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_crypto::{Signature, SigningKey};

use super::{Config, Handover};
use crate::checkpoint::{Milestone, Succession};
use crate::committee::{Change, Domain, Vouchers};
use crate::dag::ledger::Base;
use crate::rejection::Rejection;
use crate::view::Time;
use crate::wire::{put_signature, read_signature};

/// The end of the epoch a member sits in, as it waits for a quorum of the
/// committee to say the same: the closings it has, its own among them if
/// the committee holds it, and where the next epoch begins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closing {
    succession: Succession,
    opening: Base,
}

impl Closing {
    /// The member of `config`, whose epoch ended with `change` and left
    /// the ledger at `ended`, with the shard at `state`, closes it.
    #[must_use]
    pub fn new(config: &Config, change: Change, state: Milestone, ended: &Base) -> Self {
        let vouchers = config.vouchers();
        let own = config.key().map(|key| (config.node, key));
        let opening = ended.opening(change.epoch());
        Self {
            succession: Succession::sign(change, state, vouchers.domain(), own),
            opening,
        }
    }

    /// How the epoch ended, on the word of those that closed it so far.
    #[must_use]
    pub const fn succession(&self) -> &Succession {
        &self.succession
    }

    /// Where the next epoch begins.
    #[must_use]
    pub const fn opening(&self) -> &Base {
        &self.opening
    }

    /// Takes in the closings `told` has that it lacks, of members of the
    /// committee of `config`.
    pub fn hear(&mut self, config: &Config, told: &Succession) {
        self.succession.gather(told, config.vouchers());
    }

    /// The epoch the member of `config` goes on to, once a quorum closed
    /// its own.
    #[must_use]
    pub fn handover(&self, config: &Config) -> Option<Handover> {
        Handover::after(config, &[], &self.succession, self.opening.led_by().clone()).ok()
    }

    /// Writes the closings it has, then where the next epoch begins.
    ///
    /// # Errors
    ///
    /// When `out` takes no more, or a part is too long for its count.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.succession.encode(out)?;
        self.opening.encode(out)
    }

    /// Reads what [`Closing::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or a part does not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            succession: Succession::decode(reader)?,
            opening: Base::decode(reader)?,
        })
    }
}

/// What a signature that a member sits in an epoch is over, after the
/// domain.
const PRESENT: &[u8] = b"oleaph-bft present";

/// A member's word that it sat in an epoch at a time by its clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presence {
    time: Time,
    signature: Signature,
}

impl Presence {
    /// The word of the holder of `key`, at `time`, that it sits in the
    /// epoch of `domain`.
    #[must_use]
    pub fn sign(key: &SigningKey, domain: Domain, time: Time) -> Self {
        Self {
            time,
            signature: key.sign(&statement(domain, time)),
        }
    }

    /// Whether it was said at most `span` before or after `now`.
    #[must_use]
    pub fn is_within(&self, span: Duration, now: Time) -> bool {
        self.time.after(span) >= now && now.after(span) >= self.time
    }

    /// Checks that `member`, one of the committee of `vouchers`, said it
    /// of that committee's epoch.
    ///
    /// # Errors
    ///
    /// When `member` is not of the committee, or did not sign it.
    pub fn verify(&self, member: NodeId, vouchers: &Vouchers) -> Result<(), Rejection> {
        let said = statement(vouchers.domain(), self.time);
        vouchers.committee().check(member, &said, &self.signature)
    }

    /// Writes the time, `u64`, then the signature.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.time.get().to_le_bytes())?;
        put_signature(out, &self.signature)
    }

    /// Reads what [`Presence::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or the signature does not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            time: Time::new(reader.read()?),
            signature: read_signature(reader)?,
        })
    }
}

/// What a member signs to say that it sat in the epoch of `domain` at
/// `time`.
fn statement(domain: Domain, time: Time) -> Vec<u8> {
    let time = time.get().to_le_bytes();
    [domain.as_bytes().as_slice(), PRESENT, &time].concat()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_codec::Reader;
    use oleaph_consensus::NodeId;

    use super::{Closing, Presence};
    use crate::checkpoint::{Milestone, Succession};
    use crate::committee::{Domain, Vouchers};
    use crate::dag::{Base, Config};
    use crate::fixture::{DOMAIN, change_to, closed_in, key, vouchers};
    use crate::view::{Epoch, Time};

    fn member(node: u64) -> Config {
        Config::new(NodeId::new(node), key(node), vouchers(), Epoch::FIRST)
    }

    /// The word of `signers` that the first epoch ended with the change to
    /// `members`.
    fn told(members: &[u64], signers: &[u64]) -> Succession {
        closed_in(DOMAIN, 1, members, signers)
    }

    /// The end of the first epoch as `node` closes it.
    fn closing(node: u64) -> Closing {
        // The ledger before the first height, as a base encodes itself.
        let base = Base::decode(&mut Reader::new(&[0; 65])).unwrap();
        let change = change_to(1, &[1, 2, 3, 4]).change().clone();
        Closing::new(&member(node), change, Milestone::NONE, &base)
    }

    #[test]
    fn a_member_goes_on_once_a_quorum_closed_the_epoch() {
        let members = [1, 2, 3, 4];
        let mut own = closing(1);
        assert_eq!(own.succession(), &told(&members, &[1]), "its own");
        own.hear(&member(1), &told(&members, &[2]));
        own.hear(&member(1), &told(&members, &[1, 2]));
        assert_eq!(own.succession(), &told(&members, &[1, 2]));
        assert_eq!(own.handover(&member(1)), None, "two of four");
        // Of another change, a stranger, or one that forged another's.
        own.hear(&member(1), &told(&[1, 2, 3], &[2, 3, 4]));
        own.hear(&member(1), &told(&members, &[7]));
        assert_eq!(own.succession(), &told(&members, &[1, 2]));
        own.hear(&member(1), &told(&members, &[4]));
        let handover = own.handover(&member(1)).unwrap();
        assert_eq!(handover.epoch(), Epoch::new(1));
        assert_eq!(handover.succession(), told(&members, &[1, 2, 4]));
        assert_eq!(own.opening().epoch(), Epoch::new(1));
    }

    #[test]
    fn one_the_committee_does_not_hold_goes_by_the_word_of_those_it_does() {
        let mut follower = closing(5);
        assert_eq!(follower.succession(), &told(&[1, 2, 3, 4], &[]));
        follower.hear(&member(5), &told(&[1, 2, 3, 4], &[1, 2, 3]));
        assert!(follower.handover(&member(5)).is_some());
    }

    #[test]
    fn a_closing_reads_back_as_it_was_written() {
        let own = closing(2);
        let mut bytes = Vec::new();
        own.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Closing::decode(&mut reader), Ok(own));
        assert_eq!(reader.remaining(), 0);
        for cut in 0..bytes.len() {
            assert!(Closing::decode(&mut Reader::new(&bytes[..cut])).is_err());
        }
    }

    const AT: Time = Time::new(5_000);

    #[test]
    fn a_word_counts_for_its_member_epoch_and_time_only() {
        let said = Presence::sign(&key(2), vouchers().domain(), AT);
        let member = NodeId::new(2);
        assert_eq!(said.verify(member, &vouchers()), Ok(()));
        assert!(said.verify(NodeId::new(3), &vouchers()).is_err(), "another");
        assert!(said.verify(NodeId::new(9), &vouchers()).is_err(), "no one");
        let elsewhere = Vouchers::new(vouchers().committee().clone(), Domain::new([9; 32]));
        assert!(said.verify(member, &elsewhere).is_err(), "another epoch");
        let later = Presence {
            time: Time::new(5_001),
            ..said
        };
        assert!(later.verify(member, &vouchers()).is_err(), "another time");
    }

    #[test]
    fn a_word_is_lately_said_up_to_the_span_either_way() {
        let said = Presence::sign(&key(2), vouchers().domain(), AT);
        let within = |now| said.is_within(Duration::from_nanos(100), Time::new(now));
        assert!(within(5_000) && within(5_100) && within(4_900), "lately");
        assert!(!within(5_101), "too long ago");
        assert!(!within(4_899), "by a clock too far ahead");
    }

    #[test]
    fn a_word_survives_its_encoding() {
        let said = Presence::sign(&key(2), vouchers().domain(), AT);
        let mut bytes = Vec::new();
        said.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Presence::decode(&mut reader).unwrap(), said);
        assert!(reader.finish().is_ok(), "all of it");
        let _last = bytes.pop();
        assert!(Presence::decode(&mut Reader::new(&bytes)).is_err(), "cut");
    }
}
