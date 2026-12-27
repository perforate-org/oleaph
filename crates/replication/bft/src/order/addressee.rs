//! Whom a client's signature on its ingresses is for: a shard, by the
//! committee the client believes there.
//!
//! The ids of shards and namespaces are small numbers, the same in any two
//! clusters, and a client may well sign in both with one key. So a signature
//! names the committee too, by [`Vouchers::name`]: a hash of its members'
//! keys and of its domain, which goes back to the shard's first committee.
//! Whoever is handed an ingress that was signed for one cluster cannot have
//! another apply it, not even who runs the first: a client that signs for a
//! committee believes only what its members say.
//!
//! It names what the client knows of already, so nobody has to tell it, and
//! takes no room: the shard knows whom it may name.

use std::io::{self, Write};
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::Digest;
use oleaph_shard::{NamespaceId, Shard, ShardId};

use crate::committee::Vouchers;
use crate::view::Time;
use crate::wire::{put_count, read_count};

/// How long a shard takes ingresses signed for a committee once another sits
/// in its place: 15 minutes. A client may learn of the other as late as it
/// checks who sits, and an ingress may apply for a while after it is signed.
pub const LINGER: Duration = Duration::from_secs(900);

/// The most committees that sat before for which an ingress may be signed
/// still: each is one more signature to check for a forged one.
const FORMER: usize = 7;

/// A shard, and the committee a client believes there: whom it signs
/// ingresses for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Addressee {
    namespace: NamespaceId,
    shard: ShardId,
    committee: Digest,
}

impl Addressee {
    /// `shard`, whose state `vouchers` vouch for.
    #[must_use]
    pub fn new(shard: &Shard, vouchers: &Vouchers) -> Self {
        Self::named(shard, vouchers.name())
    }

    /// `shard`, kept by the committee called `committee`.
    const fn named(shard: &Shard, committee: Digest) -> Self {
        Self {
            namespace: shard.namespace(),
            shard: shard.id(),
            committee,
        }
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// What a signature for it, of a kind that `context` tells, starts with:
    /// `context | namespace u32 | shard u64 | committee`.
    pub(super) fn heads(&self, context: &[u8]) -> Vec<u8> {
        [
            context,
            &self.namespace.get().to_le_bytes(),
            &self.shard.get().to_le_bytes(),
            self.committee.as_bytes(),
        ]
        .concat()
    }
}

/// The committees for which a client may have signed an ingress to a shard,
/// each by its name: the one that sits, and those that did lately.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sittings {
    /// Each that did, with the time until which an ingress may be for it,
    /// from the one that left first on.
    former: Vec<(Digest, Time)>,
    /// The one that sits, once one did.
    sitting: Option<Digest>,
}

impl Sittings {
    /// Learns that the committee called `name` sits at `now`, and forgets
    /// those that left too long ago.
    pub(crate) fn sit(&mut self, name: Digest, now: Time) {
        let left = self.sitting.replace(name).filter(|left| *left != name);
        self.former
            .extend(left.map(|left| (left, now.after(LINGER))));
        self.former
            .retain(|(left, until)| *left != name && *until >= now);
        let over = self.former.len().saturating_sub(FORMER);
        let _oldest = self.former.drain(..over);
    }

    /// Whom an ingress for `shard` may be signed for, the likeliest first.
    pub(crate) fn of(&self, shard: &Shard) -> impl Iterator<Item = Addressee> {
        let former = self.former.iter().rev().map(|(name, _)| name);
        let names = self.sitting.iter().chain(former);
        names.map(|name| Addressee::named(shard, *name))
    }

    /// Writes how many left, `u32`, and each name and time, `u64`, then how
    /// many sit, `u32`, and its name.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub(super) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        put_count(&mut &mut *out, self.former.len())?;
        for (name, until) in &self.former {
            out.write_all(name.as_bytes())?;
            out.write_all(&until.get().to_le_bytes())?;
        }
        put_count(&mut &mut *out, self.sitting.iter().len())?;
        self.sitting
            .iter()
            .try_for_each(|name| out.write_all(name.as_bytes()))
    }

    /// Reads what [`Sittings::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes do not spell one.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let former = (0..read_count(reader)?)
            .map(|_| Ok((Digest::new(reader.read()?), Time::new(reader.read()?))))
            .collect::<Result<_, DecodeError>>()?;
        let sitting = match read_count(reader)? {
            0 => None,
            1 => Some(Digest::new(reader.read()?)),
            _ => return Err(DecodeError::Invalid),
        };
        Ok(Self { former, sitting })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_codec::{DecodeError, Reader};
    use oleaph_crypto::merkle::Digest;

    use super::{Addressee, FORMER, LINGER, Sittings};
    use crate::fixture::shard;
    use crate::view::Time;

    fn name(seed: u8) -> Digest {
        Digest::new([seed; 32])
    }

    fn at(seconds: u64) -> Time {
        Time::ZERO.after(Duration::from_secs(seconds))
    }

    /// Whom an ingress may be for, each by the seed of its name.
    fn seeds(sittings: &Sittings) -> Vec<u8> {
        let seed = |whom: Addressee| {
            assert_eq!(whom, Addressee::named(&shard(), whom.committee));
            whom.committee.as_bytes()[0]
        };
        sittings.of(&shard()).map(seed).collect()
    }

    #[test]
    fn a_committee_that_left_counts_until_it_lingered_unless_it_comes_back() {
        let mut sittings = Sittings::default();
        assert!(seeds(&sittings).is_empty(), "nobody sat");
        sittings.sit(name(1), at(0));
        sittings.sit(name(1), at(9_000));
        assert_eq!(seeds(&sittings), [1], "once");
        sittings.sit(name(2), at(9_100));
        sittings.sit(name(3), at(9_200));
        assert_eq!(seeds(&sittings), [3, 2, 1], "the latest first");
        let gone = at(9_100).after(LINGER);
        sittings.sit(name(3), gone);
        assert_eq!(seeds(&sittings), [3, 2, 1], "to the end");
        sittings.sit(name(3), gone.after(Duration::from_nanos(1)));
        assert_eq!(seeds(&sittings), [3, 2], "the first left first");
        sittings.sit(name(2), gone.after(Duration::from_nanos(2)));
        assert_eq!(seeds(&sittings), [2, 3], "back");
    }

    #[test]
    fn no_more_than_a_few_count() {
        let mut sittings = Sittings::default();
        for seed in 1..=20 {
            sittings.sit(name(seed), at(1));
        }
        let kept = seeds(&sittings);
        assert_eq!(kept.len(), FORMER.saturating_add(1));
        assert_eq!(kept.first(), Some(&20));
        assert_eq!(kept.last(), Some(&13), "the latest");
    }

    #[test]
    fn they_read_as_they_are_written() {
        let mut sittings = Sittings::default();
        for seed in 0..4 {
            let mut bytes = Vec::new();
            sittings.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            assert_eq!(Sittings::decode(&mut reader), Ok(sittings.clone()));
            assert_eq!(reader.finish(), Ok(()), "all of it");
            sittings.sit(name(seed), at(u64::from(seed)));
        }
        let two = [[0_u8, 0, 0, 0], [2, 0, 0, 0]].concat();
        let read = Sittings::decode(&mut Reader::new(&two));
        assert_eq!(read, Err(DecodeError::Invalid), "one sits at most");
    }
}
