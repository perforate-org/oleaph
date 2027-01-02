//! What a replica applies the committed commands to.

use std::io;

use oleaph_codec::{DecodeError, Reader};

use crate::image::{Footprint, Image, Imaging, Stage};
use crate::log::{Fast, FastId};
use crate::members::Members;
use crate::position::{Index, Term};

/// The state machine the committed commands go to, in log order.
pub trait Machine: Send + 'static {
    /// What applying a command gives its proposer.
    type Output: Send + 'static;
    /// Its state, as a snapshot keeps it and a leader sends it.
    type Image: Image;
    /// A state a leader's image goes into.
    type Stage: Stage;
    /// An image it takes outside the replica's lock.
    type Imaging: Imaging<Image = Self::Image>;

    /// Learns that the entries from now on are of `term`, and those before
    /// of an earlier one. It may be told so again once it started anew.
    fn enter(&mut self, _term: Term) {}

    /// Learns that the change of members committed at `index` names
    /// `members`. Its state says from then on that it holds the log up to
    /// there, if it keeps who the members are.
    fn change(&mut self, _index: Index, _members: &Members) {}

    /// Applies the command committed at `index`. The replica that
    /// proposed it hands its proposer what it gives.
    ///
    /// # Errors
    ///
    /// When it could not do as every other replica does with the command:
    /// it cannot read it, or its disk failed. This stops the replica, as
    /// its state would no longer be theirs. A command that all of them
    /// refuse alike is no error, but an output.
    fn apply(&mut self, index: Index, command: &[u8]) -> io::Result<Self::Output>;

    /// Applies the write `fast` on the fast path, committed at `index`,
    /// as [`Machine::apply`] does a command, unless its state holds the
    /// write already: a new leader may take back a write that its
    /// snapshot alone holds, which commits it again, or one its gateway
    /// gave up on before it sent a write applied since. It keeps the ids
    /// it applied and those given up on, by gateway, in its state.
    ///
    /// # Errors
    ///
    /// As [`Machine::apply`].
    fn apply_fast(&mut self, index: Index, fast: &Fast) -> io::Result<Self::Output>;

    /// Learns that this replica proposed the command it applied last, and
    /// is about to hand its proposer what it gave. It is told of each
    /// such command in log order, before it applies another; of a command
    /// that another replica proposed, or that this one took from its
    /// journal as it started, it is not. A machine that does something in
    /// the world outside does it here, so that one replica does it, once.
    fn proposed_here(&mut self) {}

    /// Holds the write `id` on the fast path, which a leader dropped at
    /// `index`, without applying it: it never applies it from then on.
    fn withhold(&mut self, index: Index, id: FastId);

    /// Whether its state holds the write `id` on the fast path: once it
    /// does, a witness forgets its record of it, which a snapshot it took
    /// from a leader may hold.
    fn holds(&self, id: FastId) -> bool;

    /// How far its state holds the log: the last index it applied a
    /// command at, or took or restored an image at, whichever is later. A
    /// replica that starts goes on applying after it, so it is never
    /// before the journal's snapshot: the machine keeps its last image
    /// durable.
    fn applied(&self) -> Index;

    /// What all it applied did to its state, up to [`Machine::applied`], in
    /// short. It keeps it in its state, so that an image holds it, and takes
    /// into it nothing that two replicas may do in different ways and be right,
    /// as how they keep what they hold: a replica stops once its footprint is
    /// not that of a majority of the voters.
    fn footprint(&self) -> Footprint;

    /// How far it applied the log before the replica stopped, or
    /// [`Index::ZERO`] if it did not note so beside its state, for entries
    /// that did something beside it that a crash undid. They committed then,
    /// so they apply again as the replica starts, before it hears from
    /// anybody: a leader may no longer have them, and send an image that does
    /// not do what they do.
    ///
    /// # Errors
    ///
    /// When it cannot read what it noted, which stops the replica.
    fn noted(&self) -> io::Result<Index>;

    /// Learns that the disk holds the log up to `through`, or that it
    /// applied more of what the disk holds.
    fn retained(&mut self, _through: Index) {}

    /// Learns that the journal is about to drop the entries it applied for
    /// good, over a leader's image or none at all: what applying them again
    /// after a crash would do beside its state must be done, durably.
    ///
    /// # Errors
    ///
    /// When it cannot be, which stops the replica.
    fn relinquish(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// Its state now, which holds the log up to `at`. It keeps the image
    /// durable until it takes the next one, since the journal drops the
    /// entries the image holds.
    ///
    /// # Errors
    ///
    /// When it cannot, which stops the replica.
    fn image(&mut self, at: Index) -> io::Result<Self::Image>;

    /// Starts an image of its state, which holds the log up to `at`, to
    /// take outside the replica's lock while it goes on applying: as
    /// [`Machine::image`] does, but where the image costs about as much
    /// as the state is large, the replica need not wait for it. A machine
    /// whose images are cheap takes it here ([`Ready`](crate::Ready)).
    ///
    /// # Errors
    ///
    /// When it cannot, which stops the replica.
    fn hold(&mut self, at: Index) -> io::Result<Self::Imaging>;

    /// A state to put a leader's image of about `size` bytes in, which holds
    /// the log up to `at`: empty, or with some of an image in that ended no
    /// later ([`Stage`]).
    ///
    /// # Errors
    ///
    /// When it cannot, which stops the replica.
    fn stage(&mut self, size: u64, at: Index) -> io::Result<Self::Stage>;

    /// Takes `stage`, which holds every command up to `at`, in place of
    /// its state, durably: as [`Machine::image`] keeps an image.
    ///
    /// # Errors
    ///
    /// When it cannot, which stops the replica.
    fn restore(&mut self, stage: Self::Stage, at: Index) -> io::Result<()>;

    /// The next work on what it keeps on its disk that is due and goes on
    /// beside everything else, images too: it is asked after each image, and
    /// again after each such work, until nothing is due.
    fn upkeep(&mut self) -> Option<Box<dyn Upkeep>> {
        None
    }

    /// How far such work is behind: whoever writes more waits for it.
    fn strain(&mut self) -> Strain {
        Strain::NONE
    }
}

/// Work on what a machine keeps on its disk, see [`Machine::upkeep`]. It may
/// take as long as all that is there takes to write.
pub trait Upkeep: Send {
    /// Does it, while it `goes_on`: asks that often, and ends with that error
    /// otherwise, which is the replica's own and not one of the machine's.
    ///
    /// # Errors
    ///
    /// When it cannot, which stops the replica.
    fn run(self: Box<Self>, goes_on: &dyn Fn() -> io::Result<()>) -> io::Result<Kept>;
}

/// What came of an [`Upkeep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kept {
    /// It is done, and more may be due.
    Done,
    /// The machine has something else in the place of what it was of.
    Moot,
}

/// What a [`Strain`] starts with, as a follower tells it.
const STRAINED: u8 = 48;

/// How many times a rate halves from no strain to the most.
const HALVINGS: u32 = 5;

/// How far a replica's disk is behind what it is told, in thousandths of what
/// it can bear.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Strain(u32);

impl Strain {
    /// It keeps up.
    pub const NONE: Self = Self(0);
    /// It can bear no more.
    pub const MOST: Self = Self(1000);

    /// So many thousandths, at most [`Strain::MOST`].
    #[must_use]
    pub const fn new(thousandths: u32) -> Self {
        if thousandths < Self::MOST.0 {
            Self(thousandths)
        } else {
            Self::MOST
        }
    }

    /// How far `held` is past `most`, where as much as `most` again is all it
    /// can bear.
    #[must_use]
    pub fn past(held: u64, most: u64) -> Self {
        let past = held
            .saturating_sub(most)
            .saturating_mul(Self::MOST.0.into());
        let strain = past.checked_div(most).unwrap_or(0);
        u32::try_from(strain).map_or(Self::MOST, Self::new)
    }

    /// What is left to bear, as an index for a quorum to agree on.
    pub(super) fn ease(self) -> Index {
        Index::new(Self::MOST.0.saturating_sub(self.0).into())
    }

    /// The strain that leaves `ease`.
    pub(super) fn leaving(ease: Index) -> Self {
        let ease = u32::try_from(ease.get()).unwrap_or(Self::MOST.0);
        Self(Self::MOST.0.saturating_sub(ease))
    }

    /// `rate` under it: half as much for each fifth of it.
    pub(super) fn slows(self, rate: u64) -> u64 {
        let halvings = self.0.saturating_mul(HALVINGS);
        let whole = halvings.checked_div(Self::MOST.0).unwrap_or(0);
        let part = halvings.checked_rem(Self::MOST.0).unwrap_or(0);
        let halved = rate.checked_shr(whole).unwrap_or(0);
        let more = (halved >> 1).saturating_mul(part.into());
        halved.saturating_sub(more.checked_div(Self::MOST.0.into()).unwrap_or(0))
    }

    /// Whether `tag` starts one, as a follower tells it.
    pub(super) const fn tags(tag: u8) -> bool {
        tag == STRAINED
    }

    /// Appends its binary form to `out`: 48, thousandths u32.
    pub(super) fn encode(self, out: &mut Vec<u8>) {
        out.push(STRAINED);
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    /// Reads one that takes up all of `bytes`.
    pub(super) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let (_tag, thousandths) = (reader.read::<u8>()?, reader.read()?);
        reader.finish()?;
        Ok(Self::new(thousandths))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;

    use super::Strain;

    #[test]
    fn a_strain_grows_with_what_is_held_past_enough() {
        assert_eq!(Strain::past(100, 100), Strain::NONE);
        assert_eq!(Strain::past(125, 100), Strain::new(250));
        assert_eq!(Strain::past(200, 100), Strain::MOST);
        assert_eq!(Strain::past(u64::MAX, 100), Strain::MOST);
        assert_eq!(Strain::past(1, 0), Strain::NONE, "no bound at all");
        assert_eq!(Strain::new(5000), Strain::MOST);
        assert_eq!(Strain::leaving(Strain::new(300).ease()), Strain::new(300));
    }

    #[test]
    fn a_rate_halves_with_each_fifth_of_the_strain() {
        let slows = |strain| Strain::new(strain).slows(3200);
        assert_eq!([0, 200, 400, 1000].map(slows), [3200, 1600, 800, 100]);
        assert_eq!([100, 300].map(slows), [2400, 1200], "and evenly between");
    }

    #[test]
    fn a_strain_is_read_as_it_was_told() {
        let mut out = Vec::new();
        Strain::new(7).encode(&mut out);
        assert!(Strain::tags(out[0]) && !Strain::tags(0));
        assert_eq!(Strain::decode(&out), Ok(Strain::new(7)));
        assert_eq!(Strain::decode(&out[..4]), Err(DecodeError::Truncated));
        out.push(0);
        assert!(Strain::decode(&out).is_err(), "more than one");
    }
}
