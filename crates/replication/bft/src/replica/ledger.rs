//! The shard state the decided blocks make.

use oleaph_storage::Sure as _;
use std::collections::BTreeSet;
use std::io;
use std::mem;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;

use oleaph_codec::Reader;
use oleaph_crypto::{Chain, Principal, Trust};

use oleaph_shard::{Applied, FieldedShard, Reading, Shard, ShardId, ShardState};
use oleaph_storage::{
    Abort, AppName, Call, Command, Deadline, Decision, Fielded, FieldedState, KvState, Lacked,
    MessageId, Noted, Notes as _, OutcallId, Outcalled, Outcome, Packed, Request, SpaceId, Span,
    Tried, TxnId, Version,
};

use oleaph_crypto::merkle::{Digest, Twig};
use oleaph_field::FieldError;
use oleaph_storage::{
    Altered, End, Gathered, Gathering, Gathers as _, Housing as _, Mend, Mending, PagedError,
    Shelf, Shelved, Window,
};

pub use self::allowance::{Allowance, Share};
pub(crate) use self::course::Course;
use self::group::{Becomes, Group};
pub use self::parted::Parted;
use self::parting::part;
use self::rehearsal::Upkeep;
pub(crate) use self::rehearsal::{Rehearsed, Rehearsing};
pub use self::reunion::{Unwhole, reunite};
pub use self::settled::Settled;
pub use self::slack::{KeysIn, Slack};
use self::tries::Tries;
use super::annals::Annals;
use super::certified::{Claim, Outline, Proof, StateTree, Summary, Touched};
use super::haul::Haul;
#[cfg(test)]
use super::haul::{Load, Spooled};
use super::imports::{ImportId, ImportStep, Imports, Taken, Unimported, moment};
use super::listing::{self, Directing, Directory, Issue, Listed, Unlisted};
use super::pieces::Grain;
use super::pieces::Piece;
use super::receipts::{Admission, Lookup, Receipt, Receipts};
use super::rules::apps::{
    self, Apps, Brought, Handler, Incoming, Letter, Posted, Shown, Sitting, Turn, Unbrought,
};
use super::rules::calls::may;
use super::rules::grounds::{self, Grounds, Ungrounded};
use super::rules::shared::{Grown, Meter, Quota, second_of};
use super::rules::writers::{Admit, Writers};
use super::rules::{Asker, Commands, Credence, Disallowed, Proofs, Reaps, Rules, Unread, Wanted};
use super::states::{Keeps, Snapshot, Stored, decode, leading, undecodable};
use super::terms::{AmendmentCertificate, Taking, Terms};
use crate::checkpoint::{self, Framed, Height, Interval, Milestone, Succession};
use crate::committee::{Committee, Endorsement, Vouchers};
use crate::order::callers::Callers;
use crate::order::{Asked, Docket, Forgery, Gist, Illegible, Ingress, IngressId, Order, Passing};
use crate::rejection::{Fault, Rejection, Undone};
use crate::view::Epoch;
use crate::view::Time;

mod allowance;
mod course;
mod group;
mod parted;
mod parting;
mod rehearsal;
mod reunion;
mod runs;
mod settled;
mod slack;
mod tries;

/// About how many bytes a key in memory takes beside what
/// [`Footprint`](oleaph_storage::Footprint) counts: its leaf in the tree, a
/// part of the branches above that, and what is left free around both.
const BESIDE_KEY: u64 = 128;

/// A shard's state as of the last decided block: each block's commands
/// applied in order.
///
/// A height's commands are numbered from the version its state starts at,
/// one version each, whether or not the command before came to anything:
/// one that aborts leaves its version unused. So where a command stands
/// says its version, and nothing it takes to run the others. The versions
/// no read sees any more go once a height, after its commands.
///
/// Every honest replica decides the same blocks in the same order, so
/// every one holds the same state at the same version. A command is an
/// [`Ingress`] of a [`oleaph_storage::Command`] as it encodes, and applies
/// once, however often blocks hold it; splitting a shard that BFT
/// replicates comes later.
///
/// Every [`Interval`] of blocks, it names the state it holds by a
/// [`Milestone`], which the ledgers after it say it kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    state: FieldedShard,
    /// What became of the ingress that applied lately.
    receipts: Receipts,
    /// The imports open into the shard, and what they staged.
    imports: Imports,
    /// What it keeps for the apps the shard has installed, beside their
    /// keys.
    apps: Apps,
    /// The chains of keys its writers sent lately.
    callers: Callers,
    /// The tree over the keys and receipts, which names the state after
    /// every block.
    tree: StateTree,
    /// How many blocks it applied.
    height: Height,
    /// Where its state comes from, and when it is kept.
    course: Course,
    writers: Writers,
    trust: Trust,
    /// Its space's name, if its charter gives it one.
    name: Option<Arc<str>>,
    keeping_in: KeysIn,
    /// What its keys take of the memory its node allows.
    share: Share,
    terms: Terms,
    commands: Commands,
    directing: Directing,
    /// The leaves of the tree the blocks applied since it last named its
    /// state changed: empty but between [`Ledger::pass`] and
    /// [`Ledger::name`].
    touched: Touched,
    /// By how much what the spaces that share the shard hold grew in the
    /// height it is applying: empty between heights.
    grown: Grown,
    /// The commands of the height it is applying that wait to apply
    /// together: empty between heights.
    group: Group,
    /// The calls of the height it is applying that ran before their turn:
    /// empty between heights.
    tries: Tries,
    /// How many threads it applies a height in, at most.
    hands: NonZeroUsize,
    /// What the spaces that share it used in the height it is applying:
    /// none before the first such command, nor between heights.
    meter: Option<Meter>,
    /// The version the last command of the height it is applying took:
    /// none before the first, nor between heights.
    taken: Option<Version>,
    /// The state it kept at its last checkpoint before its height, which
    /// its attested root says.
    kept: Milestone,
    /// The state it kept at its height, which its attested root says
    /// from the next height on: the state holds what the root says, so
    /// the root cannot say the state.
    keeping: Option<Milestone>,
    brink: Brink,
    /// What changed it but heights.
    upkeep: Upkeep,
}

/// The ledger as it was before the first change that is of after a moment.
///
/// The shard's clock moves within a height too: a transaction across shards
/// may commit there at a moment past the height's own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Brink {
    /// Nobody asked for it.
    #[default]
    Unasked,
    /// No change was of after this moment yet.
    Ahead(Deadline),
    /// One was: this is the ledger before it.
    Passed(Box<Ledger>),
}

impl Ledger {
    /// The state `state`, before any block is decided, with a checkpoint
    /// every [`Interval::DEFAULT`] blocks.
    #[must_use]
    pub fn new(state: ShardState) -> Self {
        let tree = StateTree::of(&state, (&Receipts::new(), &Imports::default()), []).sure();
        Self::over(state.into_medium(), tree)
    }

    /// The state `state`, over which `tree` is, as [`Ledger::new`] says.
    fn over(state: FieldedShard, tree: StateTree) -> Self {
        Self {
            tree,
            state,
            receipts: Receipts::new(),
            imports: Imports::default(),
            apps: Apps::default(),
            callers: Callers::default(),
            height: Height::ZERO,
            writers: Writers::Anyone,
            trust: Trust::keys_only(),
            name: None,
            keeping_in: KeysIn::Memory,
            share: Share::default(),
            terms: Terms::first(),
            commands: Commands::KeyValue,
            directing: Directing::Unread,
            course: Course::CHARTERED,
            touched: Touched::default(),
            grown: Grown::default(),
            group: Group::default(),
            tries: Tries::default(),
            hands: oleaph_hands::most(),
            meter: None,
            taken: None,
            kept: Milestone::NONE,
            keeping: None,
            brink: Brink::Unasked,
            upkeep: Upkeep::default(),
        }
    }

    /// A ledger of the new shard `parted` names, before any block is
    /// decided, holding the keys a split handed on, on the terms it
    /// starts with. The rest is as for [`Ledger::new`].
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn born(parted: Parted) -> Result<Self, Fault> {
        let (state, apps, terms) = parted.into_parts();
        let nothing = (&Receipts::new(), &Imports::default());
        let tree = StateTree::planted(&state, nothing, apps.all_came_to())?;
        Ok(Self {
            course: Course::PARTED,
            apps,
            ..Self::over(state, tree).on(terms)
        })
    }

    /// A ledger of `shard`, which a split made while the replica took the
    /// state of the shard it split from past the split: it holds nothing,
    /// and the replica decides and serves nothing, until it takes the
    /// state at a checkpoint the shard's committee certified. The rest is
    /// as for [`Ledger::new`].
    #[must_use]
    pub fn awaiting(shard: ShardId) -> Self {
        let unknown = Shard::whole(SpaceId::DEFAULT, shard);
        Self {
            course: Course::AWAITED,
            ..Self::new(ShardState::new(unknown, KvState::default()))
        }
    }

    /// The same ledger, in which only `writers` write. Every replica of
    /// the shard must take the same, before it replays.
    #[must_use]
    pub fn writers(self, writers: Writers) -> Self {
        Self { writers, ..self }
    }

    /// The same ledger, which checks callers' chains with `trust`, such
    /// as the Internet Computer's root key for Internet Identity's users.
    /// Every replica of the shard must take the same, before it replays.
    #[must_use]
    pub fn trust(self, trust: Trust) -> Self {
        Self { trust, ..self }
    }

    /// The same ledger, which keeps its keys in `keeping_in` from now on.
    /// Each replica of the shard may choose its own: no root shows it.
    #[must_use]
    pub fn keeping_in(self, keeping_in: KeysIn) -> Self {
        Self { keeping_in, ..self }
    }

    /// The same ledger, whose keys take `share` of its node's memory: while
    /// the node's ledgers take more than it allows, the one that takes the
    /// most writes keys into files, wherever it keeps the rest.
    #[must_use]
    pub fn within(self, share: Share) -> Self {
        Self { share, ..self }
    }

    /// The same ledger, which applies a height in up to `hands` threads from
    /// now on. Each replica of the shard may choose its own: no root shows it.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn in_threads(self, hands: NonZeroUsize) -> Self {
        Self { hands, ..self }
    }

    /// The same ledger, of the space called `name`: a call that carries
    /// a request its caller signed counts only if the request names it.
    /// Every replica of the shard must take the same, before it replays.
    #[must_use]
    pub fn named(self, name: &str) -> Self {
        Self {
            name: Some(name.into()),
            ..self
        }
    }

    /// The chains of keys its writers sent lately.
    pub(crate) const fn callers(&self) -> &Callers {
        &self.callers
    }

    /// What it checks callers' chains with.
    pub(crate) const fn trusted(&self) -> &Trust {
        &self.trust
    }

    /// The name its charter gives its space, if any: users sign their
    /// requests for it.
    pub(crate) fn space_name(&self) -> Option<Arc<str>> {
        self.name.clone()
    }

    /// Whom it believes about who made the call that `asked` makes, or one
    /// that no ingress carries if it asks nothing.
    pub(crate) fn credence<'ledger>(&'ledger self, asked: &'ledger Asked) -> Credence<'ledger> {
        Credence::new(&self.trust, self.name.as_deref(), asked)
    }

    /// The same ledger, which starts on `terms`, as the charter sets
    /// them, before any block is decided. Every replica of the shard must
    /// take the same, before it replays; amendments change them after.
    #[must_use]
    pub fn on(self, terms: Terms) -> Self {
        Self { terms, ..self }
    }

    /// The same ledger, which reads the commands its senders sign by
    /// `rules` in place of the key-value model's own. Every replica of
    /// the shard must take the same, before it replays.
    #[must_use]
    pub fn ruled(self, rules: Arc<dyn Rules>) -> Self {
        Self {
            commands: Commands::Ruled(rules),
            ..self
        }
    }

    /// The same ledger, which reads the registry its terms follow by
    /// `directory`. Every replica of the shard must take the same, before
    /// it replays.
    #[must_use]
    pub fn listed(self, directory: Arc<dyn Directory>) -> Self {
        Self {
            directing: Directing::By(directory),
            ..self
        }
    }

    /// The terms it decides its parts of transactions across shards on.
    #[must_use]
    pub const fn terms(&self) -> &Terms {
        &self.terms
    }

    /// The same ledger, with a checkpoint every `interval` blocks.
    #[must_use]
    pub fn every(self, interval: Interval) -> Self {
        let course = self.course.every(interval);
        Self { course, ..self }
    }

    /// The same ledger, which keeps its keys through a restart from now on,
    /// in the directory `dir`, where no state is, wherever it kept them
    /// before.
    ///
    /// # Errors
    ///
    /// When a key cannot be read, or the directory cannot be used.
    pub(crate) fn housed(mut self, dir: &Path) -> io::Result<Self> {
        let housed = self.state.house(dir);
        housed.map_err(Fault::from)?;
        Ok(self)
    }

    /// This ledger, of the state before any height, moved on to the state
    /// `stored`, which it kept.
    ///
    /// # Errors
    ///
    /// When the kept state does not decode, or a key cannot be read.
    pub(crate) fn resume(self, stored: Stored) -> io::Result<Self> {
        let ((state, receipts, imports, apps, terms, _annals, callers), kept, held) =
            stored.decode().map_err(undecodable)?;
        Ok(Self {
            tree: StateTree::planted(&state, (&receipts, &imports), apps.all_came_to())
                .map_err(Fault::from)?,
            state,
            receipts,
            imports,
            apps,
            callers,
            terms,
            height: held.height(),
            course: self.course.taken(),
            kept,
            keeping: Some(held),
            ..self
        })
    }

    /// Applies `decided`, the commands of the height after the last one
    /// applied, as [`Ledger::advance`] does.
    #[cfg(test)]
    pub(crate) fn apply(
        &mut self,
        decided: &crate::fixture::Tick,
        vouchers: &Vouchers,
    ) -> Vec<Settled> {
        self.advance(decided.time(), decided.commands(), vouchers)
            .unwrap()
    }

    /// Applies `commands`, those of the height decided after the last one
    /// applied, at the ledger's time there, `time`, by the committee and
    /// in the domain of `vouchers`, and returns what became of each:
    /// what a height is to the ledger, whichever consensus decided it.
    ///
    /// # Errors
    ///
    /// When a key cannot be read or kept: the ledger is then of no use.
    pub fn advance<'a>(
        &mut self,
        time: Time,
        commands: impl IntoIterator<Item = &'a [u8]>,
        vouchers: &Vouchers,
    ) -> Result<Vec<Settled>, Fault> {
        let settled = self.pass(time, commands, vouchers)?;
        self.name()?;
        Ok(settled)
    }

    /// As [`Ledger::advance`], but leaves the state without a name: its
    /// attested root and its proofs are of the state it last named, until
    /// [`Ledger::name`]. What several heights change of the tree is
    /// brought up to date once for them all.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    pub(crate) fn pass<'a>(
        &mut self,
        time: Time,
        commands: impl IntoIterator<Item = &'a [u8]>,
        vouchers: &Vouchers,
    ) -> Result<Vec<Settled>, Fault> {
        let dockets: Vec<Docket> = commands.into_iter().map(Docket::from).collect();
        self.run(time, &dockets, vouchers)
    }

    /// As [`Ledger::pass`], of the commands `dockets` hold: what was read of
    /// each before, it need not read again.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    pub(crate) fn run<'a>(
        &mut self,
        time: Time,
        dockets: impl IntoIterator<Item = &'a Docket>,
        vouchers: &Vouchers,
    ) -> Result<Vec<Settled>, Fault> {
        self.height = self.height.next().unwrap_or(self.height);
        self.kept = self.keeping.take().unwrap_or(self.kept);
        let touched = &mut self.touched;
        self.receipts.advance(time, |page| touched.page(page));
        let held = (self.state.shard(), self.state.kv());
        for forgotten in self.apps.advance(held, self.receipts.now()) {
            self.touched.taken(forgotten, None);
        }
        let mut dropped = Vec::new();
        let aborts = self
            .imports
            .advance(self.receipts.now(), held, |id| dropped.push(id));
        // What the primary held ready past its deadline, it aborts.
        for abort in aborts {
            let _aborted: Option<Applied> = self.write(Command::Decide(abort))?;
        }
        for id in dropped {
            self.touched.import(id);
        }
        self.callers.sit(vouchers, self.receipts.now());
        // Before the commands, so that they leave it fuel; and after, for
        // what they asked for or answered.
        self.run_errands(vouchers.committee())?;
        let dockets: Vec<&Docket> = dockets.into_iter().collect();
        self.tries = self.try_calls(&dockets, time);
        let becoming = dockets
            .into_iter()
            .map(|docket| self.settle(docket, time, vouchers))
            .collect::<Result<_, _>>()?;
        self.write_gathered()?;
        self.record_used()?;
        let settled = self.group.settle(becoming);
        self.run_errands(vouchers.committee())?;
        self.taken = None;
        self.tries = Tries::default();
        self.forget_owed()?;
        Ok(settled)
    }

    /// Counts `command`, which ingress `id` carries, against the quota and by
    /// the length in `metered`, if any, for the space of this shard that
    /// it is of. What becomes of one past the quota is the inner error.
    fn charge(
        &mut self,
        (id, expiry): (IngressId, Time),
        metered: Option<(Quota, usize)>,
        command: &Command,
    ) -> Result<Result<(), Settled>, Fault> {
        let counted = metered.map_or(Ok(()), |metered| self.count(metered, command));
        Ok(Undone::apart(counted)?.map_err(|disallowed| {
            self.keep(id, expiry, &Receipt::Data(disallowed.outcome()));
            Settled::Disallowed(disallowed)
        }))
    }

    /// Counts `command`, of `bytes`, against `quota`.
    fn count(
        &mut self,
        (quota, bytes): (Quota, usize),
        command: &Command,
    ) -> Result<(), Undone<Disallowed>> {
        let kv = self.state.kv();
        let meter = match &mut self.meter {
            Some(meter) => meter,
            unopened @ None => {
                let second = second_of(moment(self.receipts.now()));
                unopened.insert(Meter::new(kv, second, quota)?)
            }
        };
        meter.charge(kv, command, bytes)
    }

    /// Writes down what the spaces that share the shard used in the
    /// height, and what they hold after it: once, after its commands, and
    /// before each errand among them.
    fn record_used(&mut self) -> Result<(), Fault> {
        let grown = mem::take(&mut self.grown);
        let Some(meter) = self.meter.take() else {
            return Ok(());
        };
        // A record that does not read is of no space that wrote.
        if let Ok(batch) = Undone::apart(meter.close(self.state.kv(), &grown))?
            && !batch.is_empty()
        {
            let _applied: Option<Applied> = self.write(Command::Kv(batch))?;
        }
        Ok(())
    }

    /// Writes down by how much what the shard holds for the spaces that
    /// share it grew by what was shown to it. That counts for none of them:
    /// what it erased, no space holds any more, and what it brought counts
    /// already where it came from.
    fn record_moved(&mut self) -> Result<(), Fault> {
        let grown = mem::take(&mut self.grown);
        let Some(quota) = self.quota() else {
            return Ok(());
        };
        let second = second_of(moment(self.receipts.now()));
        let meter = Meter::new(self.state.kv(), second, quota);
        if let Ok(batch) = Undone::apart(meter.and_then(|meter| meter.moved(&grown)))?
            && !batch.is_empty()
        {
            let _applied: Option<Applied> = self.write(Command::Kv(batch))?;
        }
        Ok(())
    }

    /// Forgets the versions of its keys that no read sees any more, which
    /// the height's commands left to its end.
    fn forget_owed(&mut self) -> Result<(), Fault> {
        Ok(self.state.forget_apart(self.hands, &mut self.touched)?)
    }

    /// Names the state at the height it reached: brings the tree up to
    /// date with it, and keeps that tree to prove reads against.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    pub(crate) fn name(&mut self) -> Result<(), Fault> {
        self.grow()?;
        let summary = self.summary();
        self.tree.seal(self.height, summary, self.state.kv());
        Ok(())
    }

    /// Brings the tree up to date with the state.
    fn grow(&mut self) -> Result<(), Fault> {
        let touched = mem::take(&mut self.touched);
        let held = (&self.receipts, &self.imports);
        Ok(self.tree.update(touched, &self.state, held)?)
    }

    /// Does what the shard's apps asked for, as far as `committee` can
    /// now.
    fn run_errands(&mut self, committee: &Committee) -> Result<(), Fault> {
        let now = moment(self.receipts.now());
        for settled in self.apps.settle(self.state.kv(), now) {
            self.touched.taken(settled, self.apps.came_to(settled));
        }
        let state = (self.state.shard(), &self.terms, self.state.kv());
        let errands = self.apps.errands(state, committee, now);
        errands.run(self)
    }

    /// Hands `outcalled` to the handler that awaits it, here, or has the
    /// members run it across the shards its keys lie on. One that cannot run
    /// is dropped. `None` when the shard used every version there is.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn tell(&mut self, outcalled: Outcalled) -> Result<Option<()>, Fault> {
        let Some(handler) = Apps::handing(self.state.kv(), &outcalled) else {
            return Ok(Some(()));
        };
        let ran = if handler.fits(self.state.shard().keys()) {
            match self.write(Command::Call(handler))? {
                Some(Applied::Data(Outcome::Aborted(abort))) => Some(abort),
                Some(_) => None,
                None => return Ok(None),
            }
        } else {
            Some(Abort::Ungraphed)
        };
        match ran {
            None | Some(Abort::Held { .. } | Abort::Locked { .. }) => Ok(Some(())),
            Some(Abort::Ungraphed) if self.proves() => {
                self.apps.owe(outcalled, moment(self.receipts.now()));
                Ok(Some(()))
            }
            Some(_) => Ok(self.write(Command::Outcalled(outcalled))?.map(drop)),
        }
    }

    /// Whether its members run calls of its apps across shards, which take
    /// each other's word for nothing.
    fn proves(&self) -> bool {
        let space = self.state.shard().space();
        matches!(self.terms.taking(space), Taking::Proven(_))
    }

    /// Makes `call`, which delivers a message to an app whose first key is
    /// here, unless only members can, across the shards it reaches. `None` when
    /// the shard used every version there is.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn receive(&mut self, call: &Call) -> Result<Option<Received>, Fault> {
        let refused = |abort| Some(Received::Ran(Applied::Data(Outcome::Aborted(abort))));
        if !call.fits(self.state.shard().keys()) {
            let unmade = self.state.kv().resolve(call).err();
            let unmade = unmade.or_else(|| (!self.proves()).then_some(Abort::Ungraphed));
            return Ok(unmade.map_or(Some(Received::Apart), refused));
        }
        let applied = self.write(Command::Call(call.clone()))?;
        let is_apart = |came: &Applied| {
            let beyond = Applied::Data(Outcome::Aborted(Abort::Ungraphed));
            *came == beyond && self.proves()
        };
        Ok(applied.map(|applied| {
            if is_apart(&applied) {
                Received::Apart
            } else {
                Received::Ran(applied)
            }
        }))
    }

    /// What the shard's apps published at the height it applied last, in
    /// order, unless it was taken: the member's node hands it out.
    pub(crate) fn take_posted(&mut self) -> Vec<Posted> {
        self.apps.take_posted()
    }

    /// The fuel the calls of the height it applied last burned.
    pub(crate) const fn burned(&self) -> u64 {
        self.apps.burned()
    }

    /// The first moment `committee` has something the shard's apps asked
    /// for to do at.
    pub(crate) fn errand(&self, committee: &Committee) -> Option<Deadline> {
        self.apps.errand(self.standing(), committee)
    }

    /// The shard, its terms and its keys: what its apps ask on.
    const fn standing(&self) -> (&Shard, &Terms, &FieldedState) {
        (self.state.shard(), &self.terms, self.state.kv())
    }

    /// The messages the shard's apps sent to keys of other shards, for
    /// the member `sitting` to carry.
    pub(crate) fn letters(&self, sitting: Sitting<'_>) -> Vec<Letter> {
        self.apps.letters(self.standing(), sitting)
    }

    /// The handlers of the shard's apps whose keys lie on several shards,
    /// for the member `sitting` to run there.
    pub(crate) fn handlers(&self, sitting: Sitting<'_>) -> Vec<Handler> {
        let on = (self.state.kv(), moment(self.receipts.now()));
        self.apps.handlers(on, sitting)
    }

    /// Why a height that held `carried` now would take nothing from it, if
    /// it would not.
    pub(crate) fn takes(&self, carried: &[u8]) -> Result<(), Unbrought> {
        let mut nothing = Disallowed::new("it shows nothing").into();
        for shown in Apps::open(self.standing(), carried)?.into_iter().rev() {
            match self.apps.brought(self.standing(), shown) {
                Ok(_) => return Ok(()),
                Err(why) => nothing = why,
            }
        }
        Err(nothing)
    }

    /// The requests to the web the member `sitting` is to send for the
    /// shard's apps, and when.
    pub(crate) fn requests(&self, sitting: Sitting<'_>) -> Vec<(OutcallId, Request, Turn)> {
        self.apps.requests(self.state.kv(), sitting)
    }

    /// The state at the height it reached, with `annals`, the
    /// endorsements the heights of the epoch hold, and where the
    /// committee's consensus starts again there, as it writes it: a member that
    /// takes the state from the others starts there, so the state's
    /// manifest covers it.
    ///
    /// # Errors
    ///
    /// As [`Ledger::snapshot`].
    pub(crate) fn checkpoint_from(
        &mut self,
        annals: &Annals,
        start: &[u8],
    ) -> io::Result<Snapshot> {
        self.cut(annals, start)
    }

    /// Whether a checkpoint falls at the height it reached.
    pub(crate) fn falls(&self) -> bool {
        self.course.falls(self.height)
    }

    /// Where its state comes from, and when it is kept.
    pub(crate) const fn course(&self) -> Course {
        self.course
    }

    /// As [`Ledger::snapshot`], with where the consensus starts again.
    fn cut(&mut self, annals: &Annals, start: &[u8]) -> io::Result<Snapshot> {
        self.upkeep.count();
        let own = (
            &mut self.receipts,
            &self.imports,
            &mut self.apps,
            &self.terms,
            annals,
            &self.callers,
        );
        let mut pieces = leading(own, start, self.kept)?;
        for chunk in checkpoint::cut(&self.state) {
            pieces.push(Piece::fresh(chunk?));
        }
        self.grow()?;
        let snapshot = Snapshot::of(self.height, pieces, self.keeps()?)?;
        self.keeping = Some(snapshot.milestone());
        Ok(snapshot)
    }

    /// Its keys as they are now, to be kept.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    fn keeps(&mut self) -> Result<Keeps, Fault> {
        let state = &self.state;
        let grain = Grain::of(state.kv().footprint()?.bytes());
        let twigs = self
            .tree
            .keys(|first, last| grain.is_less_than(state.extent(first, last)));
        Ok(Keeps::new(twigs, self.state.shelving()))
    }

    /// Learns that the keys of a state it kept were written, as `shelved`
    /// says: later states go by that.
    pub(crate) fn shelved(&mut self, shelved: &Shelved) {
        self.upkeep.count();
        self.state.shelved(shelved);
    }

    /// The keys to write into files next, if it is due: it keeps them there
    /// and enough changed since they last were, or it is to let some go from
    /// its node's memory ([`Ledger::within`]).
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(crate) fn gathering(&self) -> Result<Option<Gathering>, Fault> {
        let is_due = self.share.owes(in_memory(self.state.kv().medium())) || self.is_slack()?;
        Ok(is_due.then(|| self.state.gathering()).flatten())
    }

    /// Whether more changed than may wait for the files it keeps keys in.
    fn is_slack(&self) -> Result<bool, Fault> {
        let KeysIn::Files(slack) = self.keeping_in else {
            return Ok(false);
        };
        let held = self.state.kv().footprint()?;
        Ok(self.state.changed().bytes() > slack.of(held.bytes()))
    }

    /// Goes by the files `gathered` for the keys they took, unless the shard
    /// split since: it holds the same.
    ///
    /// # Errors
    ///
    /// When a key cannot be read, or they do not hold what it did.
    pub(crate) fn gathered(&mut self, gathered: &Gathered) -> Result<(), Fault> {
        self.upkeep.count();
        // The tree is of the keys as they are now before it names the files.
        self.grow()?;
        match self.state.install(gathered) {
            Err(PagedError::Fields(FieldError::Stale)) => Ok(()),
            installed => {
                installed?;
                Ok(self.tree.replant(gathered, self.state.kv())?)
            }
        }
    }

    /// Lets the files of keys go that neither it nor any of `kept`, the
    /// states kept, needs.
    ///
    /// # Errors
    ///
    /// When a file cannot be taken out.
    pub(crate) fn clear(&mut self, kept: &[&Shelf]) -> io::Result<()> {
        self.upkeep.count();
        let cleared = self.state.tidy(kept);
        Ok(cleared.map_err(Fault::from)?)
    }

    /// Whether it held just the keys of the subtree `twig` where that lies
    /// when it last named its state: they need not be taken from the others.
    pub(crate) fn holds(&self, twig: &Twig) -> bool {
        let own = self.tree.twig(twig.first(), twig.last());
        own.is_some_and(|own| own == *twig)
    }

    /// Moves on to `haul`, the state the shard kept at `state`, as
    /// if it had applied the heights up to it, and returns that state
    /// to keep.
    ///
    /// # Errors
    ///
    /// When the state is no further than its own, does not decode, or
    /// is not the one `state` names; the ledger is then as it was.
    pub(crate) fn leap(&mut self, state: Milestone, haul: &Haul) -> io::Result<Snapshot> {
        self.upkeep.count();
        // What stays of its keys is what they are now.
        self.grow()?;
        let manifest = haul.manifest().map_err(undecodable)?;
        if manifest.root() != state.root() {
            return Err(another());
        }
        let height = state.height();
        if height <= self.height {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the state is no further than the ledger's",
            ));
        }
        let (keys, altered) = self.mended(haul)?;
        let ((shard, receipts, imports, apps, terms, _annals, callers), kept) =
            decode(haul.framed(), keys).map_err(undecodable)?;
        let held = (&receipts, &imports);
        if let Altered::Keys(changed) = altered {
            let mut touched = Touched::default();
            for key in changed {
                let versions = shard.kv().versions(&key).map_err(Fault::from)?;
                touched.whole(key, versions.as_ref());
            }
            touched.all_but_keys(self.state.kv(), (&self.receipts, &self.imports));
            touched.all_but_keys(shard.kv(), held);
            for (id, _) in self.apps.all_came_to() {
                touched.taken(id, None);
            }
            for (id, content) in apps.all_came_to() {
                touched.taken(id, Some(content));
            }
            self.tree.leap(touched, &shard, held).map_err(Fault::from)?;
        } else {
            let planted = StateTree::planted(&shard, held, apps.all_came_to());
            self.tree = planted.map_err(Fault::from)?;
        }
        self.kept = kept;
        self.keeping = Some(state);
        self.state = shard;
        self.receipts = receipts;
        self.imports = imports;
        self.apps = apps;
        self.callers = callers;
        self.terms = terms;
        self.height = height;
        self.course = self.course.taken();
        let chunks = Framed::read(haul.framed()).map_err(undecodable)?.chunks();
        let pieces: Vec<_> = chunks.map(|chunk| Piece::fresh(chunk.to_vec())).collect();
        Snapshot::of(height, pieces, self.keeps()?)
    }

    /// Its keys made those of `haul`, and which of them changed. They are
    /// written into files as they come where they are not to take that much
    /// memory.
    ///
    /// # Errors
    ///
    /// When they make no tree or not that of the state, or cannot be read or
    /// written.
    fn mended(&self, haul: &Haul) -> io::Result<(Fielded, Altered)> {
        let keys = self.state.kv().medium().clone();
        let mut mending = Mending::new(keys, Version::new(u64::MAX));
        let mut twigs = Vec::new();
        for part in haul.parts() {
            let part = part?;
            twigs.push(match &part {
                Mend::Stay(first, last) => self.tree.twig(first, last),
                Mend::Are(leaves) => Twig::over(leaves, Fielded::named),
                _ => None,
            });
            mending.take(part).map_err(Fault::from)?;
            if self.keeping_in != KeysIn::Memory || self.share.owes(in_memory(mending.keys())) {
                mending.relieve().map_err(Fault::from)?;
            }
        }
        let twigs = twigs.into_iter().collect::<Option<Vec<_>>>();
        if twigs.and_then(|twigs| Twig::root(&twigs)) != Some(haul.keys()) {
            return Err(another());
        }
        Ok(mending.finish().map_err(Fault::from)?)
    }

    /// The state it kept at its height, if a checkpoint fell there.
    pub(crate) const fn keeping(&self) -> Option<Milestone> {
        self.keeping
    }

    /// The state the shard kept last before the ledger's height.
    pub(crate) const fn kept(&self) -> Milestone {
        self.kept
    }

    /// Applies the next height as [`Ledger::pass`] does, when the shard
    /// applied it before: `kept` is the state the shard kept there, if a
    /// checkpoint fell there. The ledger cuts none itself, as it does not
    /// know where the committee's consensus starts again, which the state
    /// says. What the shard's apps publish there was published before.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    pub(crate) fn repass<'a>(
        &mut self,
        time: Time,
        commands: impl IntoIterator<Item = &'a [u8]>,
        kept: Option<Milestone>,
        vouchers: &Vouchers,
    ) -> Result<(), Fault> {
        self.upkeep.count();
        let _settled = self.pass(time, commands, vouchers)?;
        let _posted = self.take_posted();
        self.keeping = kept;
        Ok(())
    }

    /// The same ledger, which remembers how it was at the moment `to`
    /// ([`Ledger::until`]).
    pub(crate) fn watching(self, to: Time) -> Self {
        Self {
            brink: Brink::Ahead(moment(to)),
            ..self
        }
    }

    /// The ledger as it was before the first change of after the moment it
    /// watches, unless it made none since.
    pub(crate) fn until(&self) -> Option<&Self> {
        match &self.brink {
            Brink::Passed(before) => Some(before),
            Brink::Unasked | Brink::Ahead(_) => None,
        }
    }

    /// The attested root of the state it holds: what its committee's
    /// members sign after each block.
    #[must_use]
    pub fn attested(&self) -> Digest {
        self.tree.attested(&self.summary())
    }

    /// What [`Ledger::attested`] says of the shard besides its keys
    /// and receipts, with what makes the root of it: it names the state
    /// kept last before the ledger's height.
    #[must_use]
    pub fn outline(&self) -> Outline {
        self.tree.outline(self.summary())
    }

    /// The height it reached, and what it holds for its shard and its apps.
    pub(super) fn into_part(self) -> (Height, FieldedShard, Apps) {
        (self.height, self.state, self.apps)
    }

    /// What it keeps for its apps.
    #[cfg(test)]
    pub(super) const fn apps(&self) -> &Apps {
        &self.apps
    }

    /// The state it holds, its keys and its graph.
    pub(crate) const fn state(&self) -> &FieldedShard {
        &self.state
    }

    /// The attested root of a tree made afresh from what it holds, which
    /// the tree it keeps as it applies must match.
    #[cfg(test)]
    pub(crate) fn afresh(&self) -> Digest {
        let held = (&self.receipts, &self.imports);
        let tree = StateTree::of(&self.state, held, self.apps.all_came_to());
        tree.unwrap().attested(&self.summary())
    }

    /// As [`Ledger::afresh`], as if no import were open.
    #[cfg(test)]
    pub(crate) fn afresh_without_imports(&self) -> Digest {
        let held = (&self.receipts, &Imports::default());
        let tree = StateTree::of(&self.state, held, self.apps.all_came_to());
        tree.unwrap().attested(&self.summary())
    }

    /// As [`Ledger::afresh`], as if the shard held no graph.
    #[cfg(test)]
    pub(crate) fn afresh_without_graph(&self) -> Digest {
        let bare = FieldedShard::new(self.state.shard().clone(), self.state.kv().clone());
        let held = (&self.receipts, &self.imports);
        let tree = StateTree::of(&bare, held, self.apps.all_came_to());
        tree.unwrap().attested(&self.summary())
    }

    /// What it holds, encoded as a checkpoint keeps it, with no annals.
    #[cfg(test)]
    pub(crate) fn encoded(&self) -> Haul {
        self.encoded_from(&[])
    }

    /// As [`Ledger::encoded`], with where the consensus starts again.
    #[cfg(test)]
    pub(crate) fn encoded_from(&self, start: &[u8]) -> Haul {
        let annals = Annals::default();
        let parts = (
            &self.state,
            &self.receipts,
            &self.imports,
            &self.apps,
            &self.terms,
            &annals,
            &self.callers,
        );
        let framed = super::states::encode(parts, start, self.kept).unwrap();
        let leaves = super::states::leaves(&self.state);
        let keys = Twig::over(&leaves, Fielded::named).map(|twig| twig.hash());
        let keys = keys.unwrap_or_else(|| Twig::root(&[]).unwrap());
        let all = (!leaves.is_empty()).then(|| Load::Taken(Spooled::Here(leaves)));
        Haul::new(framed, keys, all.into_iter().collect())
    }

    /// What the attested root says of the shard besides its keys and
    /// receipts.
    fn summary(&self) -> Summary {
        Summary::of(&self.state, self.receipts.now(), &self.terms, self.kept)
    }

    /// A proof of what the shard holds in `span`, against
    /// [`Ledger::attested`].
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn prove_keys(&self, span: &Span) -> Result<Proof, Fault> {
        self.prove_keys_at(&span.clone().into(), self.state.kv().version())
    }

    /// A proof of what the shard held of `window` at version `at`, against
    /// [`Ledger::attested`].
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn prove_keys_at(&self, window: &Window, at: Version) -> Result<Proof, Fault> {
        let kv = self.state.kv();
        Ok(self.tree.prove_keys(self.summary(), kv, window, at)?)
    }

    /// A proof of what became of ingress `id`, which expires at
    /// `expiry`, against [`Ledger::attested`].
    ///
    /// # Errors
    ///
    /// When a key beside it cannot be read.
    pub fn prove_receipt(&self, id: IngressId, expiry: Time) -> Result<Proof, Fault> {
        let held = (self.state.kv(), &self.receipts);
        let proof = self.tree.prove_receipt(self.summary(), held, (id, expiry));
        Ok(proof?)
    }

    /// A proof of where the transaction across shards `id` stands,
    /// against [`Ledger::attested`].
    ///
    /// # Errors
    ///
    /// When a key beside it cannot be read.
    pub fn prove_txn(&self, id: TxnId) -> Result<Proof, Fault> {
        let proof = self.tree.prove_txn(self.summary(), self.state.kv(), id);
        Ok(proof?)
    }

    /// A proof of `claim`, against [`Ledger::attested`]. The shard and
    /// its version come with any proof: one of the shard's first key is
    /// as small as any.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn prove(&self, claim: &Claim) -> Result<Proof, Fault> {
        Ok(match claim {
            Claim::Keys(window) => self.prove_keys_at(window, self.state.kv().version())?,
            Claim::KeysAt(window, at) => self.prove_keys_at(window, *at)?,
            Claim::Newest(keys) => {
                let kv = self.state.kv();
                self.tree.prove_newest(self.summary(), kv, keys)?
            }
            Claim::Receipt(id, expiry) => self.prove_receipt(*id, *expiry)?,
            Claim::Txn(id) => self.prove_txn(*id)?,
            Claim::Sent(ids) => self.tree.prove_sent(self.summary(), self.state.kv(), ids)?,
            Claim::Taken(ids) => {
                let came = self.came_to(ids);
                self.tree
                    .prove_taken(self.summary(), self.state.kv(), came)?
            }
            Claim::Graph(read) => self
                .tree
                .prove_graph(self.summary(), self.state.graph(), read),
            Claim::State => self.prove_keys(&self.first_key())?,
        })
    }

    /// What each of the messages `ids` came to, of those it was brought and
    /// still knows, as its leaf holds it.
    pub(crate) fn came_to<'ids>(
        &self,
        ids: &'ids BTreeSet<MessageId>,
    ) -> impl Iterator<Item = (MessageId, Vec<u8>)> + use<'_, 'ids> {
        let came = ids.iter();
        came.filter_map(|id| Some((*id, self.apps.came_to(*id)?)))
    }

    /// The first key its shard holds, alone.
    fn first_key(&self) -> Span {
        let start = self.shard().start();
        Span::new(start, End::Before([start, &[0]].concat())).unwrap_or(Span::FULL)
    }

    /// [`Ledger::prove`] against the state it reached at `height`, one
    /// of the last few it applied: unless `claim` is of a receipt or the
    /// graph, the ledger no longer keeps that state, or the transaction
    /// came further since.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn prove_back(&self, height: Height, claim: &Claim) -> Result<Option<Proof>, Fault> {
        if height == self.height {
            return self.prove(claim).map(Some);
        }
        let kv = self.state.kv();
        Ok(match claim {
            Claim::Keys(window) => self.tree.prove_keys_back(height, kv, window, None)?,
            Claim::KeysAt(window, at) => {
                self.tree.prove_keys_back(height, kv, window, Some(*at))?
            }
            Claim::Newest(keys) => self.tree.prove_newest_back(height, kv, keys)?,
            Claim::State => {
                let first = self.first_key().into();
                self.tree.prove_keys_back(height, kv, &first, None)?
            }
            Claim::Txn(id) => self.tree.prove_txn_back(height, kv, *id)?,
            Claim::Sent(ids) => self.tree.prove_sent_back(height, kv, ids)?,
            Claim::Taken(ids) => {
                let came = self.came_to(ids);
                self.tree.prove_taken_back(height, came)?
            }
            Claim::Receipt(..) | Claim::Graph(_) => None,
        })
    }

    /// How many blocks it applied.
    #[must_use]
    pub const fn height(&self) -> Height {
        self.height
    }

    /// The time of the last block it applied, or zero before the first.
    #[must_use]
    pub const fn now(&self) -> Time {
        self.receipts.now()
    }

    /// What became of `ingress`, as of the last decided block.
    #[must_use]
    pub fn lookup(&self, ingress: &Ingress) -> Lookup {
        self.status(ingress.id(), ingress.expiry())
    }

    /// What became of the ingress `id`, which expires at `expiry`, as of
    /// the last decided block.
    #[must_use]
    pub fn status(&self, id: IngressId, expiry: Time) -> Lookup {
        self.receipts.lookup(id, expiry)
    }

    /// The registry's version the ledger would take from `listed`, as of
    /// the terms now: later than they follow, or why not.
    ///
    /// # Errors
    ///
    /// Why a block that held `listed` now would not take it.
    pub fn listing(&self, listed: &Listed) -> Result<u64, Unlisted> {
        let directory = self.directing.directory().ok_or(Unlisted::Unfollowed)?;
        listing::check(&self.terms, self.state.shard().id(), listed, directory)
            .map(|listing| listing.version())
    }

    /// The shards that `listed` proves the registry the terms follow records
    /// splits of this one to have made, or founded beside it, earliest first
    /// of each, at whatever version.
    ///
    /// # Errors
    ///
    /// Why the proofs prove nothing of the registry.
    pub fn issue_of(&self, listed: &Listed) -> Result<Vec<ShardId>, Unlisted> {
        let directory = self.directing.directory().ok_or(Unlisted::Unfollowed)?;
        listing::issue_of(&self.terms, self.state.shard().id(), listed, directory)
    }

    /// Takes what `listed` proves the registry the terms follow lists for
    /// the shard, splitting the shard as it records, and returns the
    /// registry's version, and the shards that the splits made or that are
    /// founded beside it.
    fn list(&mut self, listed: &Listed) -> Result<(u64, Vec<Parted>), Undone<Unlisted>> {
        let directory = self.directing.directory().ok_or(Unlisted::Unfollowed)?;
        let listing = listing::check(&self.terms, self.state.shard().id(), listed, directory)?;
        let Self {
            state,
            touched,
            terms,
            imports,
            apps,
            ..
        } = self;
        let mut parted = Vec::new();
        // A split waits only for a prepared transaction or an open import,
        // which wait the first as much as the rest: none is made, or all
        // are. Each new shard starts on the terms that list its committee
        // and leaves.
        let version = listing.follow(terms, |issue, born| match issue {
            Issue::Split(_) if !imports.is_empty() => Err(Unlisted::Importing.into()),
            Issue::Split(split) => part(state, touched, split).map(|made| {
                parted.extend(made.map(|right| Parted::new(right, born).with(apps.split_off())));
            }),
            Issue::Founded(shard) => {
                let shard = Shard::whole(state.shard().space(), *shard);
                parted.push(Parted::founded(shard, born));
                Ok(())
            }
        })?;
        Ok((version, parted))
    }

    /// What becomes of the command `docket` holds, in a block made at `time`
    /// by the committee of `vouchers`. A change it takes as made: only the
    /// core knows whether the committee made it.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`], as for all that applies a command.
    fn settle(
        &mut self,
        docket: &Docket,
        time: Time,
        vouchers: &Vouchers,
    ) -> Result<Becomes, Fault> {
        // Grounds that do not decode ground nothing.
        let grounded = |grounds: &[u8]| Grounds::decode(grounds).unwrap_or_default();
        let gist = match docket.read(&self.callers) {
            Ok(gist) => gist,
            Err(Illegible::Unknown) => return Ok(Settled::Forged(Forgery::Unknown).into()),
            Err(Illegible::Garbled) => return Ok(Settled::Garbled.into()),
        };
        let settled = match &**gist {
            Order::Command(_) => {
                return self.settle_one(&gist, time, &Grounds::default());
            }
            Order::Grounded(_, grounds) => {
                return self.settle_one(&gist, time, &grounded(grounds));
            }
            Order::Batch(_) => return self.settle_batch(&gist, time),
            Order::Import(_, grounds) => {
                self.write_gathered()?;
                self.settle_import(&gist, time, &grounded(grounds))?
            }
            Order::Change(change) => Settled::Change(change.epoch()),
            Order::Endorse(..) | Order::Reshape(..) | Order::Next(_) => Settled::Endorsed,
            Order::Answer(answer, by) => {
                self.write_gathered()?;
                self.answered(answer, by, vouchers)
            }
            Order::Carry(carried) => {
                self.write_gathered()?;
                self.carry(carried)?
            }
            Order::Tick => Settled::Ticked,
            Order::Amend(bytes) => {
                self.write_gathered()?;
                self.amend(bytes, vouchers)
            }
            Order::List(bytes) => {
                self.write_gathered()?;
                match Listed::decode(bytes) {
                    Ok(listed) => Undone::apart(self.list(&listed))?
                        .map_or_else(Settled::Unlisted, |(version, parted)| {
                            Settled::Listed(version, parted)
                        }),
                    Err(_) => Settled::Garbled,
                }
            }
            Order::Succeed(bytes) => {
                self.write_gathered()?;
                self.succeed(bytes)
            }
        };
        Ok(settled.into())
    }

    /// What becomes of the amendment `bytes`, by the committee of `vouchers`.
    fn amend(&mut self, bytes: &[u8], vouchers: &Vouchers) -> Settled {
        let mut reader = Reader::new(bytes);
        let certificate = AmendmentCertificate::decode(&mut reader)
            .and_then(|certificate| reader.finish().map(|()| certificate));
        certificate.map_or(Settled::Garbled, |certificate| {
            let amended = self.terms.amend(&certificate, vouchers);
            amended.map_or_else(Settled::Refused, Settled::Amended)
        })
    }

    /// What becomes of the succession of the registry that `bytes` hold.
    fn succeed(&mut self, bytes: &[u8]) -> Settled {
        let mut reader = Reader::new(bytes);
        let succession = Succession::decode(&mut reader)
            .and_then(|succession| reader.finish().map(|()| succession));
        succession.map_or(Settled::Garbled, |succession| {
            let succeeded = listing::succeed(&mut self.terms, &succession);
            succeeded.map_or_else(Settled::Unlisted, Settled::Succeeded)
        })
    }

    /// What becomes of the one ingress that `gist` is of, with `grounds`,
    /// in a block made at `time`.
    fn settle_one(&mut self, gist: &Gist, time: Time, grounds: &Grounds) -> Result<Becomes, Fault> {
        match self.spoken(gist, time) {
            Ok(mut spoken) => spoken.next().map_or_else(
                || Ok(Settled::Garbled.into()),
                |(ingress, asked)| self.take(ingress, asked, grounds),
            ),
            Err(settled) => Ok((*settled).into()),
        }
    }

    /// What becomes of the step of an import that `gist` is of, with
    /// `grounds`, in a block made at `time`.
    fn settle_import(
        &mut self,
        gist: &Gist,
        time: Time,
        grounds: &Grounds,
    ) -> Result<Settled, Fault> {
        let step = match self.spoken(gist, time) {
            Ok(mut spoken) => spoken.next(),
            Err(settled) => return Ok(*settled),
        };
        let Some((ingress, _)) = step else {
            return Ok(Settled::Garbled);
        };
        match self.fresh(ingress) {
            Ok(()) => self.import(ingress, grounds),
            Err(settled) => Ok(*settled),
        }
    }

    /// What becomes of each ingress of the batch that `gist` is of, in a
    /// block made at `time`, as of a command each: its signature is checked
    /// once for them all, and a forgery forges them all.
    fn settle_batch(&mut self, gist: &Gist, time: Time) -> Result<Becomes, Fault> {
        let spoken = match self.spoken(gist, time) {
            Ok(spoken) => spoken,
            Err(settled) => return Ok((*settled).into()),
        };
        let becoming =
            spoken.map(|(ingress, asked)| self.take(ingress, asked, &Grounds::default()));
        becoming.collect::<Result<_, _>>().map(Becomes::Batch)
    }

    /// The ingresses that `gist` is of, each with what it asks, if they
    /// speak for their sender; or what became of them.
    fn spoken<'r>(
        &mut self,
        gist: &'r Gist,
        time: Time,
    ) -> Result<impl Iterator<Item = (&'r Ingress, &'r Asked)> + use<'r>, Box<Settled>> {
        let spoken = gist.spoken((self.state.shard(), &self.callers), time, &self.trust);
        let spoken = spoken.map_err(|forgery| Box::new(Settled::Forged(forgery)))?;
        if let Some((sender, chain)) = gist.speaker() {
            self.heard(sender, &chain);
        }
        Ok(spoken)
    }

    /// Keeps `chain`, the keys that showed they speak for `sender`, for
    /// members to abridge its next orders, if it is a writer.
    fn heard(&mut self, sender: Principal, chain: &[u8]) {
        if self.writers.admit(sender) == Admit::Writer {
            self.callers.hear(chain, self.receipts.now());
        }
    }

    /// Whether `ingress` comes in time, for the first time; or what became
    /// of it.
    fn fresh(&self, ingress: &Ingress) -> Result<(), Box<Settled>> {
        let (id, expiry) = (ingress.id(), ingress.expiry());
        match self.receipts.admit(id, expiry) {
            Admission::Fresh => Ok(()),
            Admission::Untimely => Err(Box::new(Settled::Untimely)),
            Admission::Seen(receipt) => Err(Box::new(Settled::Repeated(receipt))),
        }
    }

    /// What becomes of the command `ingress` carries, which asks `asked`, with
    /// `grounds`, unless it settled before.
    ///
    /// Its sender is a writer, or it resolves a transaction whose deadline
    /// passed, or it is a controller's change to what is installed, or it only
    /// [removes what expired](Reaps): else it changes nothing. An import needs no writer: its feeds let its
    /// operator in.
    fn take(
        &mut self,
        ingress: &Ingress,
        asked: &Asked,
        grounds: &Grounds,
    ) -> Result<Becomes, Fault> {
        if self.group.holds(ingress.id()) {
            // It came before: its receipt says what became of it.
            self.write_gathered()?;
        }
        if let Err(settled) = self.fresh(ingress) {
            return Ok((*settled).into());
        }
        let (id, expiry, sender) = (ingress.id(), ingress.expiry(), ingress.sender());
        if self.writers.admit(sender) == Admit::Forbidden {
            self.write_gathered()?;
            if !self.resolves(asked) && !self.installs(sender, asked) && !self.reaps(asked) {
                self.keep(id, expiry, &Receipt::Forbidden);
                return Ok(Settled::Forbidden(sender).into());
            }
        }
        let wanted = self.commands.wanted(ingress, asked);
        let metered = wanted.metered();
        let signed = (sender, moment(self.receipts.now()));
        let wanted = wanted.apart(self.state.kv(), signed, grounds);
        // One that watches for a moment looks at each command.
        let watches = matches!(self.brink, Brink::Ahead(_));
        match wanted {
            Wanted::Own(command) if command.is_of_keys() && !watches => {
                if let Err(refused) = self.charge((id, expiry), metered, &command)? {
                    return Ok(refused.into());
                }
                let Some(version) = self.allot() else {
                    return Ok(Settled::Exhausted.into());
                };
                self.group.add((id, expiry), (version, command));
                Ok(Becomes::Gathered)
            }
            alone @ (Wanted::Own(_) | Wanted::Ruled(..) | Wanted::Garbled) => {
                self.write_gathered()?;
                let by = (id, expiry, sender);
                let settled = self.command(by, (alone, metered), asked, grounds)?;
                Ok(settled.into())
            }
        }
    }

    /// Whether `sender`, who asks `asked`, changes what the shard has
    /// installed as one of its controllers, who need not write its data.
    fn installs(&self, sender: Principal, asked: &Asked) -> bool {
        self.terms.controls(sender) && asked.installs()
    }

    /// Whether `asked` only removes values that expired.
    fn reaps(&self, asked: &Asked) -> bool {
        self.commands == Commands::KeyValue && asked.reaps().is_some_and(Reaps::is_one)
    }

    /// Whether `asked` aborts, at its primary here, a transaction across
    /// shards whose deadline passed, or which is decided already: whoever
    /// runs into its locks may, so that none holds them for good once its
    /// coordinator is gone.
    fn resolves(&self, asked: &Asked) -> bool {
        if self.commands != Commands::KeyValue {
            return false;
        }
        let Some(decide) = asked.decides() else {
            return false;
        };
        let (here, kv) = (self.state.shard(), self.state.kv());
        let primary = decide.primary();
        let at_primary = here.space() == primary.space() && here.keys().contains(primary.key());
        let now = moment(self.receipts.now());
        let expired = kv
            .prepared(decide.id())
            .is_some_and(|prepared| prepared.deadline().has_passed(now));
        let decided = kv.decided(decide.id()).is_some();
        decide.decision() == Decision::Abort && at_primary && (expired || decided)
    }

    /// What becomes of the command `wanted` of an ingress that asks `asked`,
    /// with `grounds`, which counts by `metered`.
    fn command(
        &mut self,
        (id, expiry, sender): (IngressId, Time, Principal),
        (wanted, metered): (Wanted, Option<(Quota, usize)>),
        asked: &Asked,
        grounds: &Grounds,
    ) -> Result<Settled, Fault> {
        let is_shown = !grounds.proofs().is_empty();
        if is_shown {
            // An errand may erase a space, and the next open it anew:
            // what the one before used is not the new one's. Or it gives one
            // away, with all that it used.
            self.record_used()?;
        }
        let signed = (Asker::of(sender, &self.terms), moment(self.receipts.now()));
        let credence = self.credence(asked);
        let credence = credence.owing(self.state.shard(), &self.apps);
        let seen = (self.state.kv(), self.passing(), credence);
        let proofs = Proofs::new((self.state.shard().id(), &self.terms), grounds);
        let command = match wanted.read(seen, signed, &proofs) {
            Ok(command) => command,
            Err(Unread::Garbled) => {
                self.keep(id, expiry, &Receipt::Unapplied);
                return Ok(Settled::Garbled);
            }
            Err(Unread::Fault(fault)) => return Err(fault),
            Err(Unread::Disallowed(disallowed)) => {
                self.keep(id, expiry, &Receipt::Data(disallowed.outcome()));
                return Ok(Settled::Disallowed(disallowed));
            }
        };
        if let Err(refused) = self.charge((id, expiry), metered, &command)? {
            return Ok(refused);
        }
        if let Err(ungrounded) = self.grounded(&command, grounds) {
            return Ok(Settled::Ungrounded(ungrounded));
        }
        let command = match self.told_ahead(command, grounds) {
            Ok(command) => command,
            Err(ungrounded) => return Ok(Settled::Ungrounded(ungrounded)),
        };
        let installs = matches!(command, Command::Install(_));
        // The rules let no request pass that its user did not sign.
        if let Some(request) = command.call().and_then(Call::proof) {
            self.callers.hear_user(&request.keys(), self.receipts.now());
        }
        let whole = match self.apps.read(command, self.receipts.now()) {
            Ok(command) => command,
            Err(disallowed) => {
                self.keep(id, expiry, &Receipt::Data(disallowed.outcome()));
                return Ok(Settled::Disallowed(disallowed));
            }
        };
        let held_back = self
            .unheard(&whole)
            .or_else(|| self.apps.holds_back(&whole));
        let tried = self.tries.take(id);
        let applied = if let Some(abort) = held_back {
            Applied::Data(Outcome::Aborted(abort))
        } else if let Some(applied) = self.write_tried(whole, tried)? {
            applied
        } else {
            return Ok(Settled::Exhausted);
        };
        if is_shown {
            self.record_moved()?;
        }
        if installs {
            self.apps.installed(self.state.kv());
        }
        self.keep(id, expiry, &Receipt::of(&applied));
        Ok(Settled::Applied(applied))
    }

    /// What becomes of `answer`, which a member of the committee of
    /// `vouchers` gives to a request of an app, if `by` signs it.
    fn answered(&mut self, answer: &[u8], by: &Endorsement, vouchers: &Vouchers) -> Settled {
        let statement = apps::statement(answer, vouchers.domain());
        let member = by.signer();
        let signed = vouchers.committee();
        if let Err(rejection) = signed.check(member, &statement, by.signature()) {
            return Settled::Refused(rejection);
        }
        let on = (self.state.kv(), moment(self.receipts.now()));
        self.apps
            .answered(on, member, answer)
            .map_or_else(Settled::Disallowed, |()| Settled::Answered)
    }

    /// What becomes of `carried`, a proof from another shard: messages for
    /// apps here, or the replies to some that apps here sent. It takes each as
    /// if it came alone: [`Settled::Carried`] says that it took one, or else
    /// the first tells why not.
    fn carry(&mut self, carried: &[u8]) -> Result<Settled, Fault> {
        let shown = match Apps::open(self.standing(), carried) {
            Ok(shown) => shown,
            Err(disallowed) => return Ok(Settled::Disallowed(disallowed)),
        };
        let mut first = None;
        let mut took = None;
        for each in shown {
            let settled = self.bring(each)?;
            let kept = if settled == Settled::Carried {
                &mut took
            } else {
                &mut first
            };
            let _first = kept.get_or_insert(settled);
        }
        let nothing = || Settled::Disallowed(Disallowed::new("it shows nothing"));
        Ok(took.or(first).unwrap_or_else(nothing))
    }

    /// What becomes of what a proof from another shard has `shown`.
    fn bring(&mut self, shown: Shown) -> Result<Settled, Fault> {
        let brought = match self.apps.brought(self.standing(), shown) {
            Ok(brought) => brought,
            Err(why) => return Ok(Settled::Disallowed(why.told())),
        };
        if self.apps.rests() {
            return Ok(Settled::Disallowed(Disallowed::new(
                "the height has no fuel left for it",
            )));
        }
        let now = moment(self.receipts.now());
        let (sent, call) = match brought {
            Brought::Known => return Ok(Settled::Carried),
            Brought::Reply(reply) => {
                let told = self.tell(reply)?;
                return Ok(told.map_or(Settled::Exhausted, |()| Settled::Carried));
            }
            Brought::Message(sent, call) => (sent, call),
        };
        let applied = match self.receive(&call)? {
            None => return Ok(Settled::Exhausted),
            Some(Received::Apart) => {
                self.apps.owe_message(sent, call);
                return Ok(Settled::Carried);
            }
            Some(Received::Ran(applied)) => applied,
        };
        let Some(incoming) = Incoming::of(sent, &call) else {
            return Ok(Settled::Disallowed(Disallowed::new("no message")));
        };
        let message = incoming.message();
        if self.apps.came(incoming, applied, now) {
            self.touched.taken(message, self.apps.came_to(message));
            Ok(Settled::Carried)
        } else {
            let held = Disallowed::new("a transaction holds its keys");
            Ok(Settled::Disallowed(held))
        }
    }

    /// What it may hand over to another shard now, or take: nothing while an
    /// import is open, whose span could go.
    fn passing(&self) -> Option<Passing<'_>> {
        if !self.imports.is_empty() {
            return None;
        }
        let now = moment(self.receipts.now());
        self.terms.passing(self.state.shard(), now)
    }

    /// Whether `command` stands on `grounds`: a decision on a transaction
    /// across shards needs those the shard's terms ask for, any other
    /// command none.
    fn grounded(&self, command: &Command, grounds: &Grounds) -> Result<(), Ungrounded> {
        let Command::Decide(decide) = command else {
            return Ok(());
        };
        let prepared = self.state.kv().prepared(decide.id());
        grounds::check(self.state.shard(), &self.terms, prepared, decide, grounds)
    }

    /// Why the shard prepares no part of a transaction across shards for
    /// `command`: it could never tell how the transaction ended.
    fn unheard(&self, command: &Command) -> Option<Abort> {
        let here = self.state.shard();
        let decides = command.decided_elsewhere(here.space(), here.keys())?;
        (!grounds::hears(&self.terms, decides)).then_some(Abort::Unheard(decides))
    }

    /// `command`, if it is no handler's part of a transaction whose answer
    /// another shard awaits, or `grounds` show that one prepared its own: as
    /// [`grounds::heard`].
    fn told_ahead(&self, command: Command, grounds: &Grounds) -> Result<Command, Ungrounded> {
        let Command::Ahead(ahead) = command else {
            return Ok(command);
        };
        let on = (self.state.shard(), &self.terms);
        grounds::heard(on, *ahead, grounds).map(|ahead| Command::Ahead(Box::new(ahead)))
    }

    /// What becomes of the step of an import `ingress` carries, on
    /// `grounds`, as of the ledger's clock.
    fn import(&mut self, ingress: &Ingress, grounds: &Grounds) -> Result<Settled, Fault> {
        let (id, expiry, sender) = (ingress.id(), ingress.expiry(), ingress.sender());
        let Ok(step) = ImportStep::decode(ingress.command()) else {
            self.keep(id, expiry, &Receipt::Unapplied);
            return Ok(Settled::Garbled);
        };
        let taken = match self.commands {
            Commands::KeyValue => {
                let shard = (self.state.shard(), self.state.kv(), &self.terms);
                Undone::apart(self.imports.take(sender, step, shard, self.receipts.now()))?
            }
            Commands::Ruled(_) => Err(Unimported::Ruled),
        };
        let (import, command, then) = match taken {
            Ok(Taken::Kept(import)) => {
                self.touched.import(import);
                self.keep(id, expiry, &Receipt::Imported);
                return Ok(Settled::Imported(import));
            }
            Ok(Taken::Asked(at)) => {
                self.keep(id, expiry, &Receipt::Imported);
                return Ok(Settled::Asked(at));
            }
            Ok(Taken::Drafted(import, digest)) => {
                self.touched.import(import);
                self.keep(id, expiry, &Receipt::Drafted(digest));
                return Ok(Settled::Drafted(import, digest));
            }
            Ok(Taken::Write(import, command, then)) => (import, command, then),
            Err(unimported) => {
                self.keep(id, expiry, &Receipt::Unimported(unimported.clone()));
                return Ok(Settled::Unimported(unimported));
            }
        };
        // As for a command, no receipt: the same step may come again on
        // the grounds it needs.
        if let Err(ungrounded) = self.grounded(&command, grounds) {
            return Ok(Settled::Ungrounded(ungrounded));
        }
        let Some(applied) = self.write(*command)? else {
            return Ok(Settled::Exhausted);
        };
        let outcome = match &applied {
            Applied::Data(outcome) => Some(outcome),
            Applied::Split(_) | Applied::Misrouted(_) | Applied::Locked | _ => None,
        };
        self.imports.wrote(sender, import, then, outcome);
        self.touched.import(import);
        self.keep(id, expiry, &Receipt::of(&applied));
        Ok(Settled::Applied(applied))
    }

    /// The version after the last command's, for the next one to apply at:
    /// `None` when the shard used every version there is.
    fn allot(&mut self) -> Option<Version> {
        let last = self.taken.unwrap_or_else(|| self.state.kv().version());
        let next = last.get().checked_add(1).map(Version::new)?;
        self.taken = Some(next);
        Some(next)
    }

    /// Applies the commands that gathered, in several threads, as
    /// [`Ledger::write`] does one, and keeps their receipts: before anything
    /// that goes by what they did.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn write_gathered(&mut self) -> Result<(), Fault> {
        let commands = self.group.take();
        let now = moment(self.receipts.now());
        let mut notes = (mem::take(&mut self.touched), mem::take(&mut self.grown));
        let applied = self
            .state
            .apply_apart(now, commands, self.hands, &mut notes);
        (self.touched, self.grown) = notes;
        let applied = applied?;
        for ((id, expiry), receipt) in self.group.keep(applied) {
            self.keep(id, expiry, &receipt);
        }
        Ok(())
    }

    /// Runs the calls that `dockets`, those of a height in a block made at
    /// `time`, ask of apps, before their turn: nothing changes.
    fn try_calls(&self, dockets: &[&Docket], time: Time) -> Tries {
        if self.hands == NonZeroUsize::MIN || self.commands != Commands::KeyValue {
            return Tries::default();
        }
        let gists = dockets.iter().filter_map(|docket| {
            let gist = docket.read(&self.callers).ok()?;
            matches!(**gist, Order::Command(_) | Order::Batch(_)).then_some(gist)
        });
        let gists: Vec<_> = gists.collect();
        let spoken = gists.iter().filter_map(|gist| {
            let spoken = gist.spoken((self.state.shard(), &self.callers), time, &self.trust);
            spoken.ok()
        });
        let asks: Vec<_> = spoken
            .flatten()
            .filter_map(|(ingress, asked)| Some((ingress, asked, asked.call()?)))
            .collect();
        let calls = asks.iter().map(|(ingress, _, call)| (ingress.id(), *call));
        let trials = self.state.kv().trials(moment(self.receipts.now()));
        Tries::of(&calls.collect::<Vec<_>>(), self.hands, |place| {
            let (ingress, asked, call) = asks.get(place)?;
            let open = self.is_open_to((ingress, asked), call);
            open.then(|| self.state.try_call(&trials, call))?
        })
    }

    /// Whether `call`, which `ingress` carries, which asks `asked`, is likely
    /// to run in its turn: it did not before, and its sender may ask it.
    fn is_open_to(&self, (ingress, asked): (&Ingress, &Asked), call: &Call) -> bool {
        let sender = ingress.sender();
        let now = moment(self.receipts.now());
        let credence = self.credence(asked).owing(self.shard(), &self.apps);
        let vouched = |asks: &Call| credence.vouches(self.state.kv(), asks, now);
        self.writers.admit(sender) != Admit::Forbidden
            && self.fresh(ingress).is_ok()
            && may(call, sender, vouched).is_ok()
    }

    /// Applies `command` at the version after the last command's, with the
    /// tree kept to match, but owes what it is to forget to the height's
    /// end; `None` when the shard used every version there is.
    ///
    /// # Errors
    ///
    /// As [`Ledger::advance`].
    fn write(&mut self, command: Command) -> Result<Option<Applied>, Fault> {
        self.write_tried(command, None)
    }

    /// Applies `command` as [`Ledger::write`] does, which `tried` ran before
    /// its turn, if it did.
    fn write_tried(
        &mut self,
        command: Command,
        tried: Option<Tried>,
    ) -> Result<Option<Applied>, Fault> {
        let Some(next) = self.allot() else {
            return Ok(None);
        };
        let now = moment(self.receipts.now());
        if let Brink::Ahead(to) = self.brink
            && self.state.now_after(now, &command) > to
        {
            self.brink = Brink::Unasked;
            self.brink = Brink::Passed(Box::new(self.clone()));
        }
        let Self {
            touched,
            grown,
            apps,
            height,
            ..
        } = self;
        let mut burned = 0_u64;
        let applied =
            self.state
                .apply_tried((next, now), (command, tried), |change| match change {
                    Noted::Burned(fuel) => burned = burned.saturating_add(fuel),
                    Noted::Published(app, published) => apps.publish(*height, app, published),
                    Noted::Took(..) => grown.note(change),
                    Noted::Key(..)
                    | Noted::Txn(_)
                    | Noted::Moment(_)
                    | Noted::Partition(_)
                    | Noted::Handed(_)
                    | _ => touched.note(change),
                })?;
        self.apps.burn(burned);
        if let Applied::Data(Outcome::Called { reply, .. }) = &applied {
            self.apps.reply(reply.bytes().len());
        }
        Ok(Some(applied))
    }

    /// Keeps the receipt of ingress `id`, and its page's leaf in the
    /// tree.
    fn keep(&mut self, id: IngressId, expiry: Time, receipt: &Receipt) {
        let page = self.receipts.keep(id, expiry, receipt);
        self.touched.page(page);
    }

    /// The shard it holds the state of.
    #[must_use]
    pub const fn shard(&self) -> &Shard {
        self.state.shard()
    }

    /// How much each of the spaces that share the shard may use of it,
    /// if its rules let several.
    #[must_use]
    pub fn quota(&self) -> Option<Quota> {
        self.commands.quota()
    }

    /// Whether a guest of the shard's members may read what the shard holds of
    /// each of `spans` at `now`, as its rules have it: one who holds the last
    /// key of `chain`, if it showed whom it speaks for.
    ///
    /// # Errors
    ///
    /// When it may not, or the state cannot be read.
    pub fn shows(
        &self,
        chain: Option<&Chain>,
        now: Time,
        spans: &[Span],
    ) -> Result<(), Undone<Disallowed>> {
        let guest = chain
            .map(|chain| {
                let speaking = chain.session(now.get(), &self.trust);
                speaking.map(|_key| chain.sender())
            })
            .transpose()
            .map_err(Disallowed::new)?;
        self.commands.shows(self.kv(), guest, spans)
    }

    /// Which of `parts`, those of the next version of `app` in their order,
    /// the shard does not hold, each with one it holds to pack it over.
    #[must_use]
    pub fn lacked(&self, app: &AppName, parts: &[oleaph_storage::Digest]) -> Vec<Lacked> {
        self.apps.lacked(self.kv(), app, parts)
    }

    /// The part of an app's body of `digest`, packed as the shard holds it.
    #[must_use]
    pub fn part(&self, digest: oleaph_storage::Digest) -> Option<Packed> {
        self.apps.part(digest)
    }

    /// The shard's data.
    #[must_use]
    pub const fn kv(&self) -> &FieldedState {
        self.state.kv()
    }

    /// What a read sees of the shard's state, its keys and its graph.
    #[must_use]
    pub fn reading(&self) -> Reading<'_, Fielded> {
        Reading::from(&self.state)
    }

    /// The key an import's sender last asked the shard split at, while
    /// it is inside the shard's span, after its start.
    #[must_use]
    pub fn asked(&self) -> Option<&[u8]> {
        let at = self.imports.asked()?;
        self.shard().keys().split_at(at).is_some().then_some(at)
    }
}

/// What came of a message an app here is sent.
enum Received {
    /// The call that delivers it ran, or cannot.
    Ran(Applied),
    /// It reaches other shards too: members are to run it across them.
    Apart,
}

/// About how many bytes those of `keys` that are in memory take there, with
/// what the tree has of each. The rest of what a ledger holds, which writing
/// keys into files makes no less, does not count.
fn in_memory(keys: &Fielded) -> u64 {
    let waiting = u64::try_from(keys.waiting()).unwrap_or(u64::MAX);
    let beside = waiting.saturating_mul(BESIDE_KEY);
    keys.changed().bytes().saturating_add(beside)
}

/// That a state taken from the others is not the one it was to be.
fn another() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "the state is not the one named")
}

#[cfg(test)]
mod tests;
