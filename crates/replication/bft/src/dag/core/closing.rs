//! How a member leaves an epoch that ended.
//!
//! A committee may consent to more changes than the one it makes, so its
//! consent does not show which epoch follows. A member that applied the
//! change makes no block of the epoch after it: it signs that the epoch
//! ended so, and waits until a quorum of the committee did. Their word is
//! what it shows anyone who still believes that committee, and only on it
//! does it go on to the next epoch, for the committee can decide nothing
//! more by then (`specs/tenure/tenure.qnt`).

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};

use super::{Config, Handover};
use crate::checkpoint::Succession;
use crate::committee::Change;
use crate::dag::ledger::Base;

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
    /// the ledger at `ended`, closes it.
    #[must_use]
    pub fn new(config: &Config, change: Change, ended: &Base) -> Self {
        let vouchers = config.vouchers();
        let own = vouchers.committee().key(config.node);
        let own = own.map(|_| (config.node, &config.key));
        let opening = ended.opening(change.epoch());
        Self {
            succession: Succession::sign(change, vouchers.domain(), own),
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
        Handover::after(config, &self.succession, self.opening.led_by().clone()).ok()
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

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_consensus::NodeId;

    use super::Closing;
    use crate::checkpoint::Succession;
    use crate::dag::{Base, Config};
    use crate::fixture::{DOMAIN, change_to, closed_in, key, vouchers};
    use crate::view::Epoch;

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
        let base = Base::decode(&mut Reader::new(&[0; 57])).unwrap();
        let change = change_to(1, &[1, 2, 3, 4]).change().clone();
        Closing::new(&member(node), change, &base)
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
        assert_eq!(handover.succession(), &told(&members, &[1, 2, 4]));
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
}
