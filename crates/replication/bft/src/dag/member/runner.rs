//! What applies the heights of a member's shard: its ledger, the states of
//! it that are kept, and what the heights hold of the committee's consent.
//!
//! A height comes with all it takes of the consensus that committed it, so
//! that the consensus goes on while it runs.

use std::io;
use std::sync::Arc;

use oleaph_shard::Shard;
use oleaph_storage::Version;

use super::consents::Consents;
use super::{Config, Event, Ran, Settling};
use crate::checkpoint::{Height, Milestone};
use crate::committee::{Change, ChangeCertificate, Vouchers};
use crate::dag::Base;
use crate::order::callers::Callers;
use crate::order::{Docket, Order};
use crate::rejection::Rejection;
use crate::replica::{self, Depot, Haul, Ledger, Outline, Rehearsed, Settled, Whole, Written};
use crate::vertex::Applied;
use crate::view::Time;

/// What a height of the ledger runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Load {
    height: Height,
    time: Time,
    commands: Vec<Docket>,
}

impl Load {
    /// That of the height `height` at `time`, which runs `commands` in order.
    pub(super) fn new(
        (height, time): (Height, Time),
        commands: impl IntoIterator<Item = impl Into<Docket>>,
    ) -> Self {
        Self {
            height,
            time,
            commands: commands.into_iter().map(Into::into).collect(),
        }
    }

    /// The height.
    pub(super) const fn height(&self) -> Height {
        self.height
    }

    /// Whether a command of the height names a change of the committee,
    /// which may end the epoch there.
    pub(super) fn changes(&self) -> bool {
        let mut commands = self.commands.iter();
        commands.any(|command| Order::names_change(command.as_bytes()))
    }

    fn dockets(&self) -> impl Iterator<Item = &Docket> {
        self.commands.iter()
    }
}

/// A copy of a ledger to run its next height on, before it is committed.
#[derive(Debug)]
pub(super) struct Rehearsing {
    copy: replica::Rehearsing,
    vouchers: Arc<Vouchers>,
}

impl Rehearsing {
    /// Runs `load`: `None` when that is not its next height, or cannot run.
    pub(super) fn run(self, load: &Load) -> Option<Rehearsal> {
        let Self { copy, vouchers } = self;
        if copy.height().next() != Some(load.height) {
            return None;
        }
        let ran = copy.run(load.time, load.dockets(), &vouchers).ok()?;
        Some(Rehearsal {
            load: load.clone(),
            ran,
            vouchers,
        })
    }
}

/// A height that ran on a copy of the ledger.
#[derive(Debug, Clone)]
pub(super) struct Rehearsal {
    load: Load,
    ran: Rehearsed,
    vouchers: Arc<Vouchers>,
}

impl Rehearsal {
    /// The height.
    pub(super) const fn height(&self) -> Height {
        self.load.height
    }

    /// The height, and its time.
    #[cfg(test)]
    pub(super) const fn at(&self) -> (Height, Time) {
        (self.load.height, self.load.time)
    }

    /// Whether it ran `load`.
    pub(super) fn is_of(&self, load: &Load) -> bool {
        self.load == *load
    }

    /// Has `ledger` go on to what it came to, and returns what became of
    /// the commands: `None`, and nothing changes, if the ledger was changed
    /// otherwise since.
    fn adopted_by(self, ledger: &mut Ledger) -> Option<Vec<Settled>> {
        self.ran.adopted_by(ledger)
    }

    /// A copy of what it came to, to run the next height on.
    pub(super) fn next(&self) -> Option<Rehearsing> {
        Some(Rehearsing {
            copy: self.ran.next()?,
            vouchers: Arc::clone(&self.vouchers),
        })
    }
}

/// The ledger's next height, with all it takes to apply it.
#[derive(Debug)]
pub(super) struct Due {
    load: Load,
    /// Where the consensus starts again from the height, if a state is to
    /// be kept there.
    base: Option<Base>,
    naming: Naming,
}

impl Due {
    /// The height that runs `load` and names the state it leaves as
    /// `naming` says.
    pub(super) const fn new(load: Load, naming: Naming) -> Self {
        Self {
            load,
            base: None,
            naming,
        }
    }

    /// The same, with where the consensus starts again from it.
    pub(super) fn from(self, base: Option<Base>) -> Self {
        Self { base, ..self }
    }

    /// What it runs.
    pub(super) const fn load(&self) -> &Load {
        &self.load
    }
}

/// Whether a member names the state a height leaves, for its blocks to say
/// that it applied it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Naming {
    /// It does not: a later height it commits with this one names one.
    Unnamed,
    /// It does, until the next it names.
    Latest,
    /// It does, until the next it pins ([`Attesting::Now`](super::Attesting::Now)).
    Pinned,
}

impl Naming {
    /// How a member names the state at `height`, of heights it committed
    /// together of which it pins `pinned` last, if any, and `last` is the
    /// last.
    pub(super) fn of(height: Height, last: Option<Height>, pinned: Option<Height>) -> Self {
        if pinned == Some(height) {
            Self::Pinned
        } else if last == Some(height) {
            Self::Latest
        } else {
            Self::Unnamed
        }
    }
}

/// Where a ledger stands after a height, for whoever goes on without it.
#[derive(Debug, Clone)]
pub(super) struct Reached {
    applied: Applied,
    time: Time,
    version: Version,
    shard: Shard,
    callers: Callers,
    name: Option<Arc<str>>,
}

impl Reached {
    /// Where `ledger` stands.
    pub(super) fn by(ledger: &Ledger) -> Self {
        Self {
            applied: Applied::new(ledger.height(), ledger.attested()),
            time: ledger.now(),
            version: ledger.kv().version(),
            shard: ledger.shard().clone(),
            callers: ledger.callers().clone(),
            name: ledger.namespace_name(),
        }
    }

    /// The ledger, as blocks say it: the height, and the attested root of
    /// the state there.
    pub(super) const fn applied(&self) -> Applied {
        self.applied
    }

    /// The time of its last height.
    pub(super) const fn time(&self) -> Time {
        self.time
    }

    /// The version of its last write.
    pub(super) const fn version(&self) -> Version {
        self.version
    }

    /// The shard it is of.
    pub(super) const fn shard(&self) -> &Shard {
        &self.shard
    }

    /// The name of the shard's namespace, if it has one.
    pub(super) const fn name(&self) -> Option<&Arc<str>> {
        self.name.as_ref()
    }

    /// The chains of keys its writers sent lately.
    pub(super) const fn callers(&self) -> &Callers {
        &self.callers
    }
}

/// Where the consensus goes from a height its member applied.
#[derive(Debug)]
pub(super) enum Went {
    /// On in its epoch, once it learns of these.
    On {
        /// The state the height left, if the member names it.
        named: Option<(Naming, Outline)>,
        /// What the height gave the member to tell it: a change to offer,
        /// and a state that is on disk.
        told: Vec<Event>,
    },
    /// Nowhere until the committee closed the epoch, which this ended at the
    /// height.
    Ended(Change),
}

/// What ran a height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum By {
    /// The ledger, once it was committed.
    Ledger,
    /// A copy of the ledger, before.
    Copy,
}

/// What came of a height the runner applied.
#[derive(Debug)]
pub(super) struct Executed {
    settling: Settling,
    reached: Reached,
    whole: Option<Whole>,
    went: Went,
    /// The fuel its calls burned.
    burned: u64,
    by: By,
}

impl Executed {
    /// What the node learns of the height.
    pub(super) const fn settling(&self) -> &Settling {
        &self.settling
    }

    /// The fuel its calls burned.
    pub(super) const fn burned(&self) -> u64 {
        self.burned
    }

    /// What ran it.
    pub(super) const fn by(&self) -> By {
        self.by
    }

    /// What the node learns of the height, where the ledger stands then,
    /// the last state kept whole, if one was since the height before, and
    /// where the consensus goes.
    pub(super) fn parts(self) -> (Settling, Reached, Option<Whole>, Went) {
        (self.settling, self.reached, self.whole, self.went)
    }
}

/// The ledger a member applies, with what goes along with it.
#[derive(Debug)]
pub(super) struct Runner {
    ledger: Ledger,
    /// The states of the ledger it keeps at checkpoints.
    depot: Depot,
    /// What the heights of its epoch hold of the members' consent to a
    /// change of the committee, and to a split of the shard.
    consents: Consents,
    /// Who the member is, in the committee of the epoch it sits in.
    config: Config,
}

impl Runner {
    /// Applies heights to `ledger` for the member of `config`, which keeps
    /// states of it in `depot`, and whose epoch's heights hold `consents`.
    pub(super) const fn new(
        ledger: Ledger,
        depot: Depot,
        consents: Consents,
        config: Config,
    ) -> Self {
        Self {
            ledger,
            depot,
            consents,
            config,
        }
    }

    /// The ledger, as far as it applied it.
    pub(super) const fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// The ledger, once it applies no more.
    pub(super) fn into_ledger(self) -> Ledger {
        self.ledger
    }

    /// The states it keeps.
    #[cfg(test)]
    pub(super) const fn depot(&mut self) -> &mut Depot {
        &mut self.depot
    }

    /// Who the member is, in the committee of the epoch it sits in.
    pub(super) const fn config(&self) -> &Config {
        &self.config
    }

    /// What the heights of the epoch hold of the committee's consent.
    pub(super) const fn consents(&self) -> &Consents {
        &self.consents
    }

    /// The last state it holds whole.
    pub(super) fn whole(&self) -> Option<Whole> {
        self.depot.written().cloned()
    }

    /// Goes on in the epoch of `config`, whose heights up to the one it
    /// reached hold `consents`.
    pub(super) fn enter(&mut self, config: Config, consents: Consents) {
        self.config = config;
        self.consents = consents;
    }

    /// A copy of the ledger to run its next height on, if it takes one.
    pub(super) fn rehearsing(&self) -> Option<Rehearsing> {
        Some(Rehearsing {
            copy: replica::Rehearsing::of(&self.ledger)?,
            vouchers: Arc::new(self.config.vouchers().clone()),
        })
    }

    /// Goes on to what `rehearsal` came to, in place of running its height,
    /// and returns what became of the commands: `None`, and nothing
    /// changes, if the ledger was changed otherwise since.
    pub(super) fn adopt(&mut self, rehearsal: Rehearsal) -> Option<Vec<Settled>> {
        rehearsal.adopted_by(&mut self.ledger)
    }

    /// Runs `load`, the ledger's next height, and returns what became of
    /// the commands.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(super) fn pass(&mut self, load: &Load) -> io::Result<Vec<Settled>> {
        let vouchers = self.config.vouchers();
        Ok(self.ledger.run(load.time, load.dockets(), vouchers)?)
    }

    /// Goes on from `due`, the height `by` just ran, whose commands
    /// `settled` so.
    ///
    /// The first change among its commands that the committee made ends its
    /// epoch at this height: the state there is kept, whenever the last
    /// was, for the next committee starts from it.
    ///
    /// # Errors
    ///
    /// When a key cannot be read, or the state at a checkpoint not kept.
    pub(super) fn finish(
        &mut self,
        due: Due,
        (by, mut settled): (By, Vec<Settled>),
    ) -> io::Result<Executed> {
        let burned = self.ledger.burned();
        let ended = self.end(&due, &mut settled);
        due.load.dockets().for_each(Docket::forget);
        let mut told = Vec::new();
        for (command, became) in due.load.commands.iter().zip(&settled) {
            if *became == Settled::Endorsed {
                self.consents.note(&self.config, command.as_bytes());
            }
        }
        if ended.is_none() {
            told.extend(self.consents.urge(&self.config));
        }
        let names = due.naming != Naming::Unnamed;
        if names || ended.is_some() {
            self.ledger.name()?;
        }
        self.gather()?;
        let saved = if self.ledger.falls() || ended.is_some() {
            self.keep(due.base.as_ref(), ended.as_ref())?
        } else {
            None
        };
        let whole = saved.and_then(|_| self.whole());
        told.extend(saved.map(Event::Saved));
        let ran = due.load.commands.into_iter().zip(settled);
        let ran = ran.map(|(command, became)| Ran {
            command: command.as_bytes().to_vec(),
            settled: became,
        });
        let settling = Settling {
            height: self.ledger.height(),
            time: due.load.time,
            epoch: self.config.epoch(),
            ran: ran.collect(),
            posted: self.ledger.take_posted(),
            kept: self.ledger.keeping(),
        };
        let went = ended.map_or_else(
            || Went::On {
                named: names.then(|| (due.naming, self.ledger.outline())),
                told,
            },
            Went::Ended,
        );
        Ok(Executed {
            settling,
            reached: Reached::by(&self.ledger),
            whole,
            went,
            burned,
            by,
        })
    }

    /// The first change among the commands of `due`, which `settled` so, that
    /// the committee can make: it ends the epoch. Each other is refused.
    fn end(&self, due: &Due, settled: &mut [Settled]) -> Option<Change> {
        let mut ended = None;
        let changes = due.load.commands.iter().zip(settled);
        for (command, became) in changes.filter(|(_, became)| matches!(became, Settled::Change(_)))
        {
            let Ok(Order::Change(change)) = Order::decode(command.as_bytes()) else {
                *became = Settled::Garbled;
                continue;
            };
            match self.made(&change, ended.as_ref()) {
                Ok(made) => ended = Some(made),
                Err(rejection) => *became = Settled::Refused(rejection),
            }
        }
        ended
    }

    /// The change that `change` certifies, if the committee can make it
    /// and no other `ended` the epoch before it.
    pub(super) fn made(
        &self,
        change: &ChangeCertificate,
        ended: Option<&Change>,
    ) -> Result<Change, Rejection> {
        if ended.is_some() {
            return Err(Rejection::Ended(self.config.epoch()));
        }
        self.consents.of(&self.config).admits(change)?;
        Ok(change.change().clone())
    }

    /// Keeps the state at the height the ledger reached, from which the
    /// consensus starts again at `base`, and returns the height of a state
    /// that is on disk now: the one before, for this one is written behind,
    /// or this one, if it `ended` the epoch.
    fn keep(&mut self, base: Option<&Base>, ended: Option<&Change>) -> io::Result<Option<Height>> {
        let base = base.ok_or_else(|| io::Error::other("no base at the height just committed"))?;
        let mut start = Vec::new();
        base.encode(&mut start)?;
        // The epoch after one that ended starts with no consent.
        let none = Consents::default();
        let consents = ended.map_or(&self.consents, |_| &none);
        // The ledger is kept by the files of the state before.
        let before = saved(&mut self.depot, &mut self.ledger)?;
        let snapshot = consents.snapshot(&mut self.ledger, &start)?;
        if ended.is_none() {
            self.depot.keep(snapshot)?;
            return Ok(before);
        }
        // The journal lets the epoch's blocks go next: the state is whole
        // on disk before that.
        let written = self.depot.take(snapshot)?;
        kept(&mut self.ledger, &written)?;
        Ok(Some(self.ledger.height()))
    }

    /// Has the ledger go by the files its keys were written into, once they
    /// are, and more written if they are due.
    fn gather(&mut self) -> io::Result<()> {
        if let Some(gathered) = self.depot.gathered()? {
            self.ledger.gathered(&gathered)?;
        }
        if !self.depot.is_gathering()
            && let Some(gathering) = self.ledger.gathering()?
        {
            self.depot.gather(gathering)?;
        }
        Ok(())
    }

    /// Moves the ledger on to `haul`, the state the shard kept at `state`,
    /// and keeps it.
    ///
    /// # Errors
    ///
    /// When the state cannot be written.
    pub(super) fn leap(&mut self, state: Milestone, haul: &Haul) -> io::Result<Leap> {
        let before = saved(&mut self.depot, &mut self.ledger)?;
        let Ok(snapshot) = self.ledger.leap(state, haul) else {
            return Ok(Leap::Stayed(before));
        };
        let written = self.depot.take(snapshot)?;
        kept(&mut self.ledger, &written)?;
        Ok(Leap::Moved)
    }
}

/// Whether a ledger moved on to a state of the others'.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Leap {
    /// It did.
    Moved,
    /// It did not: the state is not the one named, or no further than its
    /// own. One it kept itself at this height, if any, is on disk now.
    Stayed(Option<Height>),
}

/// Waits for the state that `depot` writes, if it writes one, and returns
/// the height it was kept at, for `ledger` to keep later ones by.
fn saved(depot: &mut Depot, ledger: &mut Ledger) -> io::Result<Option<Height>> {
    let Some(written) = depot.finish()? else {
        return Ok(None);
    };
    kept(ledger, &written)?;
    Ok(Some(written.height()))
}

/// Has `ledger` keep later states by `written`, one of its own, and lets go
/// of the files that no state needs anymore.
fn kept(ledger: &mut Ledger, written: &Written) -> io::Result<()> {
    ledger.shelved(written.shelved());
    ledger.clear(written.shelved().shelf())
}
