//! What an attested root says of the states before it.
//!
//! A committee signs some of a shard's states, not each, so most have no
//! certificate of their own. Of those it was in as a second of its clock began,
//! every attested root since tells all the same: it holds a chain of their
//! roots, each link the hash of the one before and a [`Eve`]. Whoever knows one
//! such state shows it with any state certified later, and the eves between
//! the two: a [`Lookback`].

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::Digest;
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;

use super::Summary;
use crate::checkpoint::Milestone;
use crate::view::Time;
use crate::wire::{put_count, read_count};

/// The context of a link of the chain.
const LINK: &str = "oleaph-bft 2027-01 second";

/// The last state a shard was in before a second of its clock began: its clock
/// then, and its attested root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Eve {
    clock: Time,
    root: Digest,
}

impl Eve {
    /// The state of the attested root `root`, with the clock at `clock`.
    #[must_use]
    pub const fn new(clock: Time, root: Digest) -> Self {
        Self { clock, root }
    }

    /// Whether a second begins between `clock` and `next`.
    pub(crate) const fn is_due(clock: Time, next: Time) -> bool {
        clock.second() < next.second()
    }

    /// The link that it makes after `last`.
    fn after(self, last: Digest) -> Digest {
        let mut hasher = blake3::Hasher::new_derive_key(LINK);
        let _hasher = hasher
            .update(last.as_bytes())
            .update(&self.clock.get().to_le_bytes())
            .update(self.root.as_bytes());
        Digest::new(*hasher.finalize().as_bytes())
    }

    fn encode(self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(&self.clock.get().to_le_bytes())?;
        out.write_all(self.root.as_bytes())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let clock = Time::new(reader.read()?);
        Ok(Self::new(clock, Digest::new(reader.read()?)))
    }
}

/// What a shard's attested root says of the states before it: which it kept
/// last, and the chain of those it was in as each second began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Before {
    kept: Milestone,
    seconds: Digest,
}

impl Before {
    /// Of a shard that was in none.
    pub(crate) const NONE: Self = Self {
        kept: Milestone::NONE,
        seconds: Digest::new([0; 32]),
    };

    /// The state the shard kept last.
    pub(crate) const fn kept(self) -> Milestone {
        self.kept
    }

    /// The last link of the chain.
    pub(crate) const fn seconds(self) -> Digest {
        self.seconds
    }

    /// The same, once it kept `state`, if any.
    pub(crate) fn keeping(self, state: Option<Milestone>) -> Self {
        let kept = state.unwrap_or(self.kept);
        Self { kept, ..self }
    }

    /// The same, once a second began after `eve`, if one did.
    pub(crate) fn past(self, eve: Option<Eve>) -> Self {
        let seconds = eve.map_or(self.seconds, |eve| eve.after(self.seconds));
        Self { seconds, ..self }
    }

    /// The same, with the chain of `other`.
    pub(crate) const fn chained_as(self, other: Self) -> Self {
        Self {
            seconds: other.seconds,
            ..self
        }
    }

    /// Writes the state last kept, then the last link.
    pub(crate) fn encode(self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        self.kept.encode(out)?;
        out.write_all(self.seconds.as_bytes())
    }

    /// Reads what [`Before::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            kept: Milestone::decode(reader)?,
            seconds: Digest::new(reader.read()?),
        })
    }
}

/// What leads from the state a shard was in as a second began to one that it was
/// in later: the link before the first, its eve, and each eve since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Lookback {
    last: Digest,
    eve: Eve,
    since: Vec<Eve>,
}

impl Lookback {
    /// To `eve`, which came after what `before` says, past those `since`.
    pub(crate) const fn new(before: Before, eve: Eve, since: Vec<Eve>) -> Self {
        Self {
            last: before.seconds,
            eve,
            since,
        }
    }

    /// The attested root of the state it leads to.
    pub(crate) const fn root(&self) -> Digest {
        self.eve.root
    }

    /// The same, if it leads there from the state of `summary`, and that is the
    /// last that `shard` was in before the second of `at` began.
    pub(crate) fn shown(
        &self,
        summary: &Summary,
        (shard, at): (ShardId, Deadline),
    ) -> Option<Digest> {
        let first = self.eve.after(self.last);
        let chain = self.since.iter().fold(first, |last, eve| eve.after(last));
        // No second began between the state after it and the next eve.
        let next = self.since.first();
        let next = next.map_or_else(|| summary.clock(), |eve| eve.clock);
        let wanted = Time::at(at).second();
        let is_last = self.eve.clock.second() < wanted && wanted <= next.second();
        let is_shown = summary.is_of(shard) && chain == summary.seconds() && is_last;
        is_shown.then_some(self.eve.root)
    }

    /// Writes the link before, the eve, then the count of those since, `u32`, and
    /// each.
    pub(crate) fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(self.last.as_bytes())?;
        self.eve.encode(out)?;
        put_count(out, self.since.len())?;
        self.since.iter().try_for_each(|eve| eve.encode(out))
    }

    /// Reads what [`Lookback::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let last = Digest::new(reader.read()?);
        let eve = Eve::decode(reader)?;
        let since = (0..read_count(reader)?).map(|_| Eve::decode(reader));
        Ok(Self {
            last,
            eve,
            since: since.collect::<Result<_, _>>()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_crypto::merkle::Digest;

    use super::{Before, Eve};
    use crate::checkpoint::{Height, Milestone, StateRoot};
    use crate::view::Time;

    const SECOND: u64 = 1_000_000_000;

    fn eve(nanos: u64, root: u8) -> Eve {
        Eve::new(Time::new(nanos), Digest::new([root; 32]))
    }

    #[test]
    fn a_second_is_due_once_it_begins() {
        for (clock, next, is_due) in [
            (0, SECOND - 1, false),
            (SECOND - 1, SECOND, true),
            (SECOND, 2 * SECOND - 1, false),
            (SECOND, 9 * SECOND, true),
            (SECOND, 0, false),
        ] {
            let due = Eve::is_due(Time::new(clock), Time::new(next));
            assert_eq!(due, is_due, "{clock} to {next}");
        }
    }

    #[test]
    fn each_state_makes_the_chain_another() {
        let none = Before::NONE;
        let one = none.past(Some(eve(5, 1)));
        let others = [
            none,
            none.past(Some(eve(6, 1))),
            none.past(Some(eve(5, 2))),
            one.past(Some(eve(5, 1))),
        ];
        assert!(others.iter().all(|other| other.seconds() != one.seconds()));
        assert_eq!(one.past(None), one);

        let state = Milestone::new(Height::new(3), StateRoot::new([4; 32]));
        let kept = one.keeping(Some(state));
        assert_eq!((kept.kept(), kept.seconds()), (state, one.seconds()));
        assert_eq!(kept.keeping(None), kept);
        assert_eq!(none.keeping(Some(state)).chained_as(one), kept);

        let mut bytes = Vec::new();
        kept.encode(&mut bytes).unwrap();
        assert_eq!(Before::decode(&mut Reader::new(&bytes)), Ok(kept));
    }
}
