//! What applies the heights of a member's shard: its ledger, the states of
//! it that are kept, and what the heights hold of the committee's consent.
//!
//! A height comes with all it takes of the consensus that committed it, so
//! that the consensus goes on while it runs.

use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use oleaph_beacon::Value;
use oleaph_feed::Done;
use oleaph_shard::{FieldedShard, Shard};
use oleaph_storage::Version;

use super::archive::{Archive, Offered, Word};
use super::consents::Consents;
use super::{Config, Ran, Settling};
use crate::checkpoint::Height;
use crate::committee::{Change, ChangeCertificate, Tenure, Vouchers};
use crate::dag::sync::Taken;
use crate::dag::{Base, Message};
use crate::order::callers::Callers;
use crate::order::{Docket, Drew, Order, chances};
use crate::rejection::{Fault, Rejection};
#[cfg(test)]
use crate::replica::Depot;
use crate::replica::{self, Coming, Ledger, Outline, Parted, Rehearsed, Settled, Tries};
use crate::vertex::Applied;
use crate::vertex::Given;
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

    /// How many bytes its commands take.
    pub(super) fn size(&self) -> usize {
        let sizes = self.commands.iter().map(|command| command.as_bytes().len());
        sizes.fold(0, usize::saturating_add)
    }

    /// Whether a command of the height names a change of the committee,
    /// which may end the epoch there.
    pub(super) fn changes(&self) -> bool {
        let mut commands = self.commands.iter();
        commands.any(|command| Order::names_change(command.as_bytes()))
    }

    /// Whether it can run before the committee commits it: not with a random
    /// value, which is known only then, nor after a change of who decides.
    pub(super) fn runs_ahead(&self) -> bool {
        !self.changes() && !chances::asks(self.dockets())
    }

    /// It as a ledger takes it.
    fn coming(&self) -> Coming<'_> {
        (self.time, self.dockets().collect())
    }

    /// The commands it runs.
    pub(super) fn dockets(&self) -> impl Iterator<Item = &Docket> + Clone {
        self.commands.iter()
    }
}

/// The calls of a height that ran while the one before it applied.
#[derive(Debug, Default)]
pub(super) struct Foreseen {
    load: Option<Arc<Load>>,
    tries: Tries,
}

impl Foreseen {
    /// Those of `load`.
    fn of(self, load: &Load) -> Tries {
        match self.load {
            Some(own) if *own == *load => self.tries,
            Some(_) | None => Tries::default(),
        }
    }
}

/// A copy of a ledger to run its next height on, before it is committed.
#[derive(Debug)]
pub(super) struct Rehearsing {
    copy: replica::Rehearsing,
    vouchers: Arc<Vouchers>,
}

impl Rehearsing {
    /// Runs `load`, whose calls `foreseen` ran before, and meanwhile those of
    /// the one `after` it, if it is known: `None` when that is not its next
    /// height, or cannot run.
    pub(super) fn run(
        self,
        load: &Load,
        (foreseen, after): (Foreseen, Option<Arc<Load>>),
    ) -> Option<(Rehearsal, Foreseen)> {
        let Self { copy, vouchers } = self;
        if copy.height().next() != Some(load.height) {
            return None;
        }
        let calls = (foreseen.of(load), after.as_ref().map(|next| next.coming()));
        let (ran, tries) = copy.run(load.coming(), &vouchers, calls).ok()?;
        let rehearsal = Rehearsal {
            load: load.clone(),
            ran,
            vouchers,
        };
        Some((rehearsal, Foreseen { load: after, tries }))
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
    fn adopted_by(self, ledger: &mut Ledger) -> Result<Option<Vec<Settled>>, Fault> {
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
    word: Option<Word>,
    /// Its random value, if it has one.
    value: Option<Value>,
}

impl Due {
    /// The height that runs `load` and names the state it leaves as
    /// `naming` says.
    pub(super) const fn new(load: Load, naming: Naming) -> Self {
        Self {
            load,
            base: None,
            naming,
            word: None,
            value: None,
        }
    }

    /// The same, with its random value, if it has one.
    pub(super) fn drawing(self, value: Option<Value>) -> Self {
        Self { value, ..self }
    }

    /// The same, with where the consensus starts again from it.
    pub(super) fn from(self, base: Option<Base>) -> Self {
        Self { base, ..self }
    }

    /// The same, with `word`, which the consensus learned since the height
    /// before, if it did.
    pub(super) fn with(self, word: Option<Word>) -> Self {
        Self { word, ..self }
    }

    /// Whether a state is to be kept there.
    pub(super) const fn keeps_state(&self) -> bool {
        self.base.is_some()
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
            name: ledger.space_name(),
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

    /// The name of the shard's space, if it has one.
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
        named: Option<Box<(Naming, Outline)>>,
        /// The height whose state the member settled on.
        saved: Option<Height>,
        /// The change that a quorum consents to by now, for the member to
        /// offer.
        urges: Option<Given>,
        /// The tenures the member is to post a key for.
        renews: Vec<Tenure>,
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
    offered: Option<Offered>,
    went: Went,
    /// The fuel its calls burned.
    burned: u64,
    /// Whoever drew a random value that the height did not have.
    undrawn: BTreeSet<Drew>,
    /// Only a test asks.
    #[cfg_attr(not(test), expect(dead_code, reason = "seen in how soon it is done"))]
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

    /// Whoever drew a random value that the height did not have.
    pub(super) fn take_undrawn(&mut self) -> BTreeSet<Drew> {
        std::mem::take(&mut self.undrawn)
    }

    /// What ran it.
    #[cfg(test)]
    pub(super) const fn by(&self) -> By {
        self.by
    }

    /// What the node learns of the height, where the ledger stands then,
    /// the state the member settled on, if it did since the height before,
    /// and where the consensus goes.
    pub(super) fn parts(self) -> (Settling, Reached, Option<Offered>, Went) {
        (self.settling, self.reached, self.offered, self.went)
    }
}

/// The ledger a member applies, with what goes along with it.
#[derive(Debug)]
pub(super) struct Runner {
    ledger: Ledger,
    /// The states of the ledger it keeps at checkpoints.
    archive: Archive,
    /// What the heights of its epoch hold of the members' consent to a
    /// change of the committee, and to a split of the shard.
    consents: Consents,
    /// Who the member is, in the committee of the epoch it sits in.
    config: Config,
}

/// The state of its ledger, to let pages of its graph go.
impl AsMut<FieldedShard> for Runner {
    fn as_mut(&mut self) -> &mut FieldedShard {
        self.ledger.paging()
    }
}

impl Runner {
    /// Applies heights to `ledger` for the member of `config`, which keeps
    /// states of it in `archive`, and whose epoch's heights hold `consents`.
    pub(super) const fn new(
        ledger: Ledger,
        archive: Archive,
        consents: Consents,
        config: Config,
    ) -> Self {
        Self {
            ledger,
            archive,
            consents,
            config,
        }
    }

    /// Takes what the heights since the last time did, for whoever keeps that,
    /// and the state they came to.
    pub(super) fn did(&mut self) -> (Vec<Done>, &FieldedShard) {
        let done = replica::take_done(&mut self.ledger);
        (done, self.ledger.state())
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
    pub(super) const fn archive(&self) -> &Archive {
        &self.archive
    }

    /// Where the states it keeps are.
    #[cfg(test)]
    pub(super) const fn depot(&mut self) -> &mut Depot {
        self.archive.depot()
    }

    /// Who the member is, in the committee of the epoch it sits in.
    pub(super) const fn config(&self) -> &Config {
        &self.config
    }

    /// What the heights of the epoch hold of the committee's consent.
    pub(super) const fn consents(&self) -> &Consents {
        &self.consents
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
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(super) fn adopt(&mut self, rehearsal: Rehearsal) -> io::Result<Option<Vec<Settled>>> {
        Ok(rehearsal.adopted_by(&mut self.ledger)?)
    }

    /// Runs `due`, the ledger's next height, and returns what became of
    /// the commands.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(super) fn pass(&mut self, due: &Due) -> io::Result<Vec<Settled>> {
        let vouchers = self.config.vouchers();
        let load = &due.load;
        let ran = self
            .ledger
            .run(load.time, load.dockets(), vouchers, due.value);
        Ok(ran?)
    }

    /// Goes on from `due`, the height `by` just ran, whose commands
    /// `settled` so.
    ///
    /// The first change among its commands that the committee made ends its
    /// epoch at this height: the state there is kept, whenever the last
    /// was, for the next committee starts from it.
    ///
    /// It calls `part` with each shard a split among the commands made, before
    /// anything that waits for that to be on disk.
    ///
    /// # Errors
    ///
    /// When a key cannot be read, or the state at a checkpoint not kept.
    pub(super) fn finish(
        &mut self,
        mut due: Due,
        (by, mut settled): (By, Vec<Settled>),
        part: impl Fn(&Parted),
    ) -> io::Result<Executed> {
        let burned = self.ledger.burned();
        // Only now, as what ran ahead holds for the ledger as it was then.
        let mut saved = self.archive.learn(due.word.take(), &mut self.ledger)?;
        let ended = self.end(&due, &mut settled);
        due.load.dockets().for_each(Docket::forget);
        for (command, became) in due.load.commands.iter().zip(&settled) {
            if *became == Settled::Endorsed {
                self.consents.note(&self.config, command.as_bytes());
            }
        }
        let (urges, renews) = if ended.is_none() {
            let span = self.ledger.shard().epoch();
            let renews = self.consents.renew(&self.config, span);
            (self.consents.urge(&self.config), renews)
        } else {
            (None, Vec::new())
        };
        self.ledger.hand_on(&mut settled)?;
        for parted in settled.iter().flat_map(Settled::parted) {
            let (handed, birth) = parted.handed();
            self.archive.bears(birth);
            part(&handed);
        }
        let names = due.naming != Naming::Unnamed;
        if names || ended.is_some() {
            self.ledger.name()?;
        }
        self.gather()?;
        if self.ledger.falls() || ended.is_some() {
            saved = self.keep(due.base.as_ref(), ended.as_ref())?.or(saved);
        }
        let offered = saved.and_then(|_| self.archive.offered().cloned());
        let ran = due.load.commands.into_iter().zip(settled);
        let ran = ran.map(|(command, became)| Ran {
            command,
            settled: became,
        });
        let settling = Settling {
            height: self.ledger.height(),
            time: due.load.time,
            epoch: self.config.epoch(),
            ran: ran.collect(),
            posted: self.ledger.take_posted(),
            logged: self.ledger.take_logged(),
            kept: self.ledger.keeping(),
            value: due.value,
        };
        let went = ended.map_or_else(
            || Went::On {
                named: names.then(|| Box::new((due.naming, self.ledger.outline()))),
                saved,
                urges,
                renews,
            },
            Went::Ended,
        );
        Ok(Executed {
            settling,
            reached: Reached::by(&self.ledger),
            offered,
            went,
            burned,
            undrawn: self.ledger.take_undrawn(),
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
    /// the member settled on now: the one before, if it did, for this one is
    /// written behind, or waits for the epoch that it `ended` to be closed.
    fn keep(&mut self, base: Option<&Base>, ended: Option<&Change>) -> io::Result<Option<Height>> {
        let base = base.ok_or_else(|| io::Error::other("no base at the height just committed"))?;
        let mut start = Vec::new();
        base.encode(&mut start)?;
        // The ledger is kept by the files of the state before.
        let before = self.archive.saved(&mut self.ledger)?;
        // The epoch after one that ended starts with no consent.
        let none = Consents::default();
        let consents = ended.map_or(&self.consents, |_| &none);
        let snapshot = consents.snapshot(&mut self.ledger, &start)?;
        if ended.is_none() {
            self.archive.keep(snapshot)?;
            return Ok(before);
        }
        // The member closes the epoch with this state next: it is whole on
        // disk before that.
        self.archive.take(snapshot, None, &mut self.ledger)?;
        Ok(before)
    }

    /// Has it wait at each checkpoint for the states before, as
    /// [`Archive::wait`] does.
    pub(super) const fn wait(&mut self) {
        self.archive.wait();
    }

    /// Writes keys of the ledger into files, as [`Archive::gather`] does.
    ///
    /// # Errors
    ///
    /// As [`Archive::gather`].
    pub(super) fn gather(&mut self) -> io::Result<()> {
        self.archive.gather(&mut self.ledger)
    }

    /// Settles on the newest state it has, which `shown` shows to others.
    ///
    /// # Errors
    ///
    /// As [`Archive::learn`].
    pub(super) fn settle(&mut self, shown: Message) -> io::Result<()> {
        let word = (self.ledger.height(), shown);
        let _settled = self.archive.learn(Some(word), &mut self.ledger)?;
        Ok(())
    }

    /// Moves the ledger on to the state `taken`, and keeps it. The member
    /// [settles](Runner::settle) on it once it wrote down that it starts
    /// again there.
    ///
    /// # Errors
    ///
    /// When the state cannot be written.
    pub(super) fn leap(&mut self, taken: &Taken) -> io::Result<Leap> {
        let before = self.archive.saved(&mut self.ledger)?;
        let Ok(snapshot) = self.ledger.leap(taken.state(), taken.haul()) else {
            return Ok(Leap::Stayed(before));
        };
        let shown = Some(taken.shown());
        self.archive.take(snapshot, shown, &mut self.ledger)?;
        Ok(Leap::Moved)
    }
}

/// Whether a ledger moved on to a state of the others'.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Leap {
    /// It did.
    Moved,
    /// It did not: the state is not the one named, or no further than its
    /// own. It settled on one it kept itself at this height, if any.
    Stayed(Option<Height>),
}
