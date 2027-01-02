//! One shard on its way to a moment.

use std::io;

use oleaph_cft::{Entry, Fast, Footprint, Index, Payload};
use oleaph_codec::{DecodeError, Reader};
use oleaph_levels::Release;
use oleaph_shard::{Applied, ShardId, ShardState, Split};
use oleaph_storage::{Chance, Command, Deadline, Memory, Sure as _, Version};

use crate::backup;
use crate::backup::rewind::deed::{Deed, What};
use crate::backup::rewind::{Played, Unplayable};
use crate::replica::cft::machine::steps::{Steps, split_off};
use crate::replica::cft::machine::{Carried, Held, Passage};
use crate::replica::cft::order::Logged;
use crate::snapshot::codec::Meta as _;

/// One shard on its way.
#[derive(Debug)]
pub(super) struct Track {
    state: ShardState,
    carried: Carried,
    /// The last entry it saw.
    seen: Index,
    reach: Reach,
    /// What the entries so far did, in short, as a replica has it that applied
    /// them.
    footprint: Footprint,
    /// What the one that plays did so far.
    steps: Steps,
    /// What the last one that played did.
    deed: Deed,
}

/// How far a shard is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// Entries before the moment may still come.
    Under,
    /// An entry past the moment came: the state is the one asked for.
    There,
}

impl Track {
    /// A shard whose state holds its log up to `seen`, which goes on with
    /// `carried`, and whose footprint is `footprint`.
    pub(super) fn new(
        state: ShardState,
        (seen, carried): (Index, Carried),
        footprint: Footprint,
    ) -> Self {
        Self {
            state,
            carried,
            seen,
            reach: Reach::Under,
            footprint,
            steps: Steps::default(),
            deed: Deed::new(What::Blank),
        }
    }

    /// The shard.
    pub(super) const fn shard(&self) -> ShardId {
        self.state.shard().id()
    }

    /// Whether it is where it was to go.
    pub(super) const fn is_there(&self) -> bool {
        matches!(self.reach, Reach::There)
    }

    /// The last entry it saw.
    pub(super) const fn seen(&self) -> Index {
        self.seen
    }

    /// What the shard's clock shows.
    pub(super) const fn clock(&self) -> Deadline {
        self.state.kv().now()
    }

    /// Whether it is at the state of which a snapshot has `meta` and the chunks
    /// of these `digests`. Equal states are cut into equal chunks.
    pub(super) fn is_at(&self, meta: &[u8], digests: &[[u8; 32]]) -> io::Result<bool> {
        let held = Held::read(Release::OURS, &mut Reader::new(meta));
        let same = held
            .map(Held::into_applied)
            .is_ok_and(|(applied, carried)| applied == self.seen && carried == self.carried);
        if !same {
            return Ok(false);
        }
        let mut digests = digests.iter();
        for chunk in self.state.chunks_after(None) {
            let (chunk, _) = chunk?;
            if digests
                .next()
                .is_none_or(|digest| blake3::hash(&chunk) != *digest)
            {
                return Ok(false);
            }
        }
        Ok(digests.next().is_none())
    }

    /// What the last entry that played did, and the footprint after that.
    pub(super) const fn last(&self) -> (&Deed, Footprint) {
        (&self.deed, self.footprint)
    }

    /// What a new cluster starts the shard from.
    ///
    /// # Errors
    ///
    /// [`Unplayable::Short`] when it is not where it was to go.
    pub(super) fn finish(self) -> Result<backup::Held, Unplayable> {
        let (shard, clock) = (self.shard(), self.clock());
        if !self.is_there() {
            return Err(Unplayable::Short { shard, clock });
        }
        Ok(backup::Held {
            state: self.state,
            applied: self.seen.get(),
            course: self.carried.course(),
        })
    }

    /// The state as far as its entries led.
    pub(super) fn into_state(self) -> ShardState {
        self.state
    }

    /// Plays `entry`, at `index`, unless it is past `to`: what became of
    /// it, and the new shard it makes, when it is a split that applies.
    pub(super) fn play(
        &mut self,
        to: Deadline,
        index: Index,
        entry: &Entry,
    ) -> Result<(Played, Option<Self>), Unplayable> {
        if index <= self.seen {
            return Ok((Played::Known, None));
        }
        if self.reach == Reach::There {
            self.seen = index;
            return Ok((Played::After, None));
        }
        let shard = self.state.shard().id();
        if let Some(next) = self.seen.next().filter(|next| *next < index) {
            return Err(Unplayable::Gap {
                shard,
                next,
                found: index,
            });
        }
        self.seen = index;
        self.carried.pledge_mut().enter(entry.term());
        self.steps.begin();
        let right = self
            .next(to, index, entry)
            .map_err(|_: DecodeError| Unplayable::Garbled { shard, index })?;
        if let Some(body) = self.state.kv().lacked() {
            return Err(Unplayable::Lacking { shard, index, body });
        }
        let played = match self.reach {
            Reach::Under => {
                // One with nothing in it reaches no machine.
                if !matches!(entry.payload(), Payload::Blank) {
                    self.footprint = self.steps.after(self.footprint, index);
                }
                Played::Before
            }
            Reach::There => Played::After,
        };
        Ok((played, right))
    }

    /// Plays `entry`, the next one, at `index`.
    fn next(
        &mut self,
        to: Deadline,
        index: Index,
        entry: &Entry,
    ) -> Result<Option<Self>, DecodeError> {
        match entry.payload() {
            Payload::Command(command) | Payload::Firm(command) => self.order(to, index, command),
            Payload::Fast(fast) => {
                self.fast(to, index, fast)?;
                Ok(None)
            }
            Payload::Drop(id) => {
                self.deed = Deed::new(What::Withheld);
                self.carried.gates_mut().drop_write(*id);
                Ok(None)
            }
            Payload::Blank => {
                self.deed = Deed::new(What::Blank);
                Ok(None)
            }
            Payload::Change(_) => {
                self.deed = Deed::new(What::Members);
                Ok(None)
            }
            _ => Err(DecodeError::Invalid),
        }
    }

    /// Plays the write `fast` on the fast path, as a replica's machine
    /// applies it.
    fn fast(&mut self, to: Deadline, index: Index, fast: &Fast) -> Result<(), DecodeError> {
        self.deed = Deed::new(What::Withheld);
        if self.carried.gates_mut().pass(fast) == Passage::Applies {
            let (moment, chance, command) =
                match Logged::decode(self.carried.level(), fast.command())? {
                    Logged::Command(moment, chance, command) => (moment, chance, command),
                    Logged::Foreign => {
                        self.deed = Deed::new(What::Foreign);
                        return Ok(());
                    }
                    Logged::Split(..)
                    | Logged::Meet(..)
                    | Logged::Pledge(_)
                    | Logged::Course(_) => {
                        return Err(DecodeError::Invalid);
                    }
                };
            let _applied = self.command(to, index, (moment, chance, command));
            if let Some(applied) = self.deed.applied() {
                self.carried.gates_mut().passed(fast.id(), applied);
            }
        }
        Ok(())
    }

    /// Plays the order `encoded`: the new shard it makes, when it is a
    /// split that applies.
    fn order(
        &mut self,
        to: Deadline,
        index: Index,
        encoded: &[u8],
    ) -> Result<Option<Self>, DecodeError> {
        match Logged::decode(self.carried.level(), encoded)? {
            Logged::Command(moment, chance, command) => {
                let _applied = self.command(to, index, (moment, chance, command));
                Ok(None)
            }
            Logged::Split(moment, split, _) => Ok(self.split((index, moment), &split)),
            Logged::Meet(..) => {
                self.deed = Deed::new(What::Meet);
                Ok(None)
            }
            Logged::Foreign => {
                self.deed = Deed::new(What::Foreign);
                Ok(None)
            }
            Logged::Pledge(moment) => {
                self.deed = Deed::new(What::Pledge);
                self.carried.pledge_mut().raise(moment);
                Ok(None)
            }
            Logged::Course(next) => {
                self.deed = Deed::new(What::Course);
                self.steps.took(self.carried.take(next, Release::OURS)?);
                Ok(None)
            }
        }
    }

    /// Applies `command`, stamped with `moment`, at `index`, unless it
    /// would move the shard's clock past `to`: then the shard is there.
    fn command(
        &mut self,
        to: Deadline,
        index: Index,
        (moment, chance, command): (Deadline, Chance, Command),
    ) -> Option<&Applied> {
        let moment = self.carried.pledge().applies_at(moment);
        if self.state.now_after(moment, &command) > to {
            self.reach = Reach::There;
            return None;
        }
        let (version, what) = (Version::new(index.get()), What::Command(command.kind()));
        let steps = &mut self.steps;
        let applied = self
            .state
            .apply_drawing((version, moment), (command, chance), |noted| {
                steps.noted(noted);
            })
            .sure();
        self.deed = Deed::gave(what, applied);
        self.deed.applied()
    }

    /// Splits the shard at `index`, an entry its leader stamped with
    /// `moment`, as `split` asks: the new shard, whose log starts there, when
    /// it applies.
    fn split(&mut self, (index, moment): (Index, Deadline), split: &Split) -> Option<Self> {
        let (applied, right) = match self.state.split(split, Memory::default()).sure() {
            Ok((halves, right)) => (Applied::Split(halves), Some(right)),
            Err(unsplit) => (unsplit.into(), None),
        };
        self.deed = Deed::gave(What::Split, applied);
        let right = right?;
        let footprint = split_off(self.footprint, index, split.right());
        let carried = self.carried.parted(moment);
        Some(Self::new(right, (index, carried), footprint))
    }
}
