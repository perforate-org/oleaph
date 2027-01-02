//! What becomes of a decided command.

use oleaph_crypto::Principal;
use oleaph_shard::Applied;
use oleaph_storage::PartDigest;

use super::{
    Disallowed, Epoch, Forgery, ImportId, Parted, Receipt, Rejection, Ungrounded, Unimported,
    Unlisted,
};

/// What became of one command of a decided block.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Settled {
    /// It applied to the shard, or the shard refused it, as
    /// [`ShardState::apply`](oleaph_shard::ShardState::apply) decided.
    Applied(Applied),
    /// A call of an app that is not done: it awaits the answer to a request to
    /// the web, or waits for another that does. Its receipt says what it comes to
    /// once it is.
    Awaiting,
    /// It is not a command: a faulty leader proposed bytes that decode to
    /// nothing. Every replica skips it alike, and it takes no version.
    Garbled,
    /// The shard has used every version there is, which it cannot do in
    /// any lifetime of the universe: nothing applies any more.
    Exhausted,
    /// A committee change, which takes no version: the committee of the
    /// epoch decides from the block after on.
    Change(Epoch),
    /// One member's endorsement of a committee change, which the core
    /// gathers: it takes no version.
    Endorsed,
    /// One member's answer to a request an app made of the web, which
    /// counts from now on: it takes no version.
    Answered,
    /// One member's word that it saw a key on the list of a CI service, which
    /// counts from now on: it takes no version.
    Seen,
    /// A step in putting a version of an app that a job brought, but for the
    /// last, which is [`Settled::Applied`]: it takes no version.
    Delivered,
    /// One member's report of a new version of an app, which counts from now
    /// on: it takes no version.
    Reported,
    /// A proof from another shard that brought a message to an app or the
    /// reply to one.
    Carried,
    /// Nothing but the time passed: it takes no version.
    Ticked,
    /// A committee change or an amendment the committee did not make, for
    /// the reason given: it changes nothing.
    Refused(Rejection),
    /// An amendment to the shard's terms, which made the terms of this
    /// serial. It takes no version.
    Amended(u64),
    /// Proofs of what the registry the terms follow lists, which made
    /// the terms follow this version of it, with the shards the splits it
    /// records of the shard's span made, earliest first. It takes no
    /// version.
    Listed(u64, Vec<Parted>),
    /// The word of the committee the terms believed of the registry they
    /// follow that its epoch ended, which made them believe the one that
    /// decides this epoch. It takes no version.
    Succeeded(Epoch),
    /// Proofs of a registry, or the word of its committee, that the ledger
    /// did not take, for the reason given: they change nothing.
    Unlisted(Unlisted),
    /// A command whose expiry passed, or lies more than
    /// [`WINDOW`](crate::WINDOW) ahead of the ledger's clock: it changes
    /// nothing.
    Untimely,
    /// A command that applied before, as this receipt says: it changes
    /// nothing again.
    Repeated(Receipt),
    /// A command whose signature does not speak for its sender, for the
    /// reason given: it changes nothing, and leaves no receipt, so that
    /// a forgery cannot stand in for the sender's own ingress.
    Forged(Forgery),
    /// A command from a sender that may not write to the shard: it
    /// changes nothing.
    Forbidden(Principal),
    /// A decision on a transaction across shards without the grounds it
    /// needs, for the reason given: it changes nothing, and leaves no
    /// receipt, so that it may come again with its grounds.
    Ungrounded(Ungrounded),
    /// A command that the shard's [`Rules`](super::Rules) do not allow, for the reason
    /// given: it changes nothing.
    Disallowed(Disallowed),
    /// A step of this import, which opened, staged into or abandoned it:
    /// it takes no version. A seal that wrote is [`Settled::Applied`].
    Imported(ImportId),
    /// An import's sender asked the committee to split the shard at this
    /// key, which its members endorse when they next split it: it takes
    /// no version.
    Asked(Vec<u8>),
    /// A draft of this import, whose part has this digest: it takes no
    /// version.
    Drafted(ImportId, PartDigest),
    /// A step of an import the ledger refused, for the reason given: it
    /// changes nothing.
    Unimported(Unimported),
    /// What became of each ingress of a [`SignedBatch`](crate::SignedBatch),
    /// in order, as of a command each.
    Batch(Vec<Self>),
}

impl Settled {
    /// The shards the splits it records made, if any, earliest first.
    pub(crate) fn parted(&self) -> &[Parted] {
        if let Self::Listed(_, parted) = self {
            parted
        } else {
            &[]
        }
    }

    /// The same, to change.
    pub(super) fn parted_mut(&mut self) -> &mut [Parted] {
        if let Self::Listed(_, parted) = self {
            parted
        } else {
            &mut []
        }
    }

    /// What becomes of a proof from another shard, by what became of each
    /// thing it shows: [`Settled::Carried`] when that took one, or else the
    /// first tells why not.
    pub(super) fn of_shown<E>(shown: impl IntoIterator<Item = Result<Self, E>>) -> Result<Self, E> {
        let mut first = None;
        let mut took = None;
        for settled in shown {
            let settled = settled?;
            let kept = if settled == Self::Carried {
                &mut took
            } else {
                &mut first
            };
            let _first = kept.get_or_insert(settled);
        }
        let nothing = || Self::Disallowed(Disallowed::new("it shows nothing"));
        Ok(took.or(first).unwrap_or_else(nothing))
    }
}
