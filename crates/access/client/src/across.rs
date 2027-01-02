//! Transactions across shards, with the client as their coordinator.
//!
//! The client reads each shard from its leader at the version that leader
//! applied last when the transaction first touched the shard, and keeps a
//! [`Draft`] per shard. To commit, it prepares every shard's part at once,
//! then tells the primary, the shard of the first key written, how the
//! transaction came out: that decision is final. The other shards are
//! told after it, all at once: however many shards it touches, a
//! transaction takes three rounds of calls. The caller is answered before
//! the third, where a client can go on with it on its own ([`telling`]): what
//! the client does next waits for it only where it touches the same keys.
//! Others find the part a shard holds prepared, and ask its primary. A
//! transaction whose coordinator gave up half way leaves its locks behind;
//! whoever runs into them past their deadline resolves them
//! ([`resolve`](crate::resolve())).
//!
//! A transaction that touched one shard only commits there in one call, and
//! locks nothing ([`Whole`]).
//!
//! A transaction may span spaces. Spaces alike in assurance mix
//! freely; a crash fault tolerant one and a Byzantine fault tolerant one
//! mix only with the leave the registry gives that pair, a [`Mixed`]. The
//! transaction is then decided on the crash fault tolerant side, and is
//! only as safe as that side, whose operator it trusts: the Byzantine
//! fault tolerant shards take the coordinator's word for it, as their
//! committees agreed to when the spaces were let mix.
//!
//! A Byzantine fault tolerant shard may ask for proofs before it decides
//! a part it holds prepared: the coordinator then gathers them from the
//! other shards, as their members prove where the transaction stands, and
//! offers the decision again with them.

pub(crate) mod ahead;
pub(crate) mod collect;
pub(crate) mod flush;
pub(crate) mod glance;
mod handover;
mod listing;
pub(crate) mod paying;
mod pieces;
pub(crate) mod resolve;
pub(crate) mod telling;

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use futures_util::TryFutureExt as _;
use futures_util::future::{Either, join, join_all, ready, try_join_all};
use oleaph_codec::Order;
use oleaph_graph::{
    EdgeIntent, EdgeIntents, Finding, GlobalVertexId, GraphRead, Refusal, Removal, Roster, Vgp,
};
use oleaph_logs::RequestId;
use oleaph_meta::{Assurance, Mix};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::group::{self, beside};
use oleaph_storage::{
    Abort, AppName, Barred, Command, Deadline, Decide, Decided, Decision, Draft, Ends, KeyValue,
    KvOp, Leaving, Limit, Lock, LogEntry, Metered, Missing, Moments, Outcome, Outline,
    Part as Piece, PartDigest, Prepare, Primary, Quota, Release, Scout, Span, Touches, TxnId,
    Version, Wanted, Whole, Window, WriteBatch, run_apart,
};
use oleaph_watches::Footing;

use self::ahead::too_many;
use self::glance::glance;
use self::listing::listed_at;
use self::pieces::{Entries, Valued, entries_at, value_at};
use self::resolve::{clear, decide, decision, grounded, proving, told};
use self::telling::{Telling, caught_up, caught_up_on};
use crate::remote::{Asked, Call, Grasp, Holding, MOST_LATEST, Progress, Reply, bounds};
use crate::shards::results::Finds;
use crate::shards::untold::Changed;
use crate::shards::{Error, Shards};

/// How long a coordinator means to take over a transaction across shards,
/// from when it starts to prepare it: past that, whoever runs into its
/// locks resolves it.
pub const LOCK_TTL: Duration = Duration::from_secs(5);

/// [`LOCK_TTL`] for a transaction that touches a Byzantine fault tolerant
/// shard: a committee may need several views, each up to eight seconds
/// long while a member is faulty, to decide each step.
pub const BFT_LOCK_TTL: Duration = Duration::from_secs(60);

/// The most times [`Across::run_in`] runs a call ahead: each run past
/// the first reads one key or span more than the one before.
const MOST_RUNS: usize = 1 << 12;

/// How long a coordinator means to take over a transaction that touches a
/// shard kept as `assurance` says.
const fn lock_ttl(assurance: Assurance) -> Duration {
    match assurance {
        Assurance::Cft => LOCK_TTL,
        Assurance::Bft | _ => BFT_LOCK_TTL,
    }
}

/// How a transaction came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Transacted {
    /// A quorum holds the writes, made at this version; or the
    /// transaction wrote nothing and read this version.
    Committed(Version),
    /// A write after its read version touched what it read, or a lock
    /// was in the way: it wrote nothing.
    Aborted,
    /// It never reached the log: a part of it is too large for that. It
    /// wrote nothing.
    Rejected,
    /// A shard's rules let its sender write none of it, for this reason:
    /// it wrote nothing.
    Barred(Barred),
    /// It may or may not take effect: it timed out, or its leader lost
    /// leadership after logging it.
    Unknown,
}

/// How a transaction came out, and why, when a shard refused its part.
#[derive(Debug)]
pub(crate) enum Ending {
    /// It came out so.
    Out(Transacted),
    /// It wrote nothing, as a shard refused its part for this reason.
    Refused(Abort),
    /// It wrote nothing, as on this shard something is held for this call,
    /// which awaits an answer.
    InTheWay(ShardId, RequestId),
}

impl Ending {
    /// This, unless nothing came of the transaction for what was in its way.
    fn gone_through(self) -> Option<Self> {
        let is_gone = matches!(self, Self::Out(Transacted::Aborted) | Self::Refused(_));
        (!is_gone).then_some(self)
    }
}

/// Leave for one transaction to span two spaces of different
/// assurances, as the registry gives it: see [`Across::admit`]. A client
/// hands one out as [`Client::mixed`](crate::Client::mixed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mixed(Mix);

impl Mixed {
    /// The leave the registry gave as `mix`.
    pub(crate) const fn given(mix: Mix) -> Self {
        Self(mix)
    }
}

/// The client as the coordinator of transactions across shards.
#[derive(Debug)]
pub struct Coordinator<'shards, S> {
    shards: &'shards S,
}

impl<S> Clone for Coordinator<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Coordinator<'_, S> {}

impl<'shards, S: Shards> Coordinator<'shards, S> {
    /// A coordinator for transactions on `shards`.
    #[must_use]
    pub const fn new(shards: &'shards S) -> Self {
        Self { shards }
    }

    /// Starts a transaction across every shard it will touch, whose keys
    /// are keys of `space` unless named in another.
    #[must_use]
    pub const fn begin(self, space: SpaceId) -> Across<'shards, S> {
        Across {
            coordinator: self,
            home: space,
            mixes: BTreeSet::new(),
            parts: BTreeMap::new(),
            by: None,
            logged: Vec::new(),
            turn: None,
            wanted: None,
            waits: Waits::ForAll,
        }
    }

    /// As [`Coordinator::begin`], for a transaction that is `call` alone, once
    /// the shards are told of what this client changed that `call` may touch. It
    /// waits for others as its `turn` says, if it does.
    async fn begin_for(
        self,
        (space, call): (SpaceId, &oleaph_storage::Call),
        turn: Option<Turn>,
    ) -> Across<'shards, S> {
        caught_up(self.shards, |_, changed| changed.meets_call(call)).await;
        Across {
            turn: turn.map(Box::new),
            waits: Waits::ForNone,
            ..self.begin(space)
        }
    }

    /// Hands `span` of `space` over from the shard that holds it to
    /// the shard `to`: the version of the shard it came from at which it
    /// did.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when the client knows no shards of `space`,
    /// [`Error::Failed`] when it is Byzantine fault tolerant, or the shard
    /// does not hold all of the span and more, or `to` is not one to take
    /// it; [`Error::Refused`] or [`Error::Contended`] when other work kept
    /// being in the way, and the span stays where it was; and
    /// [`Error::Uncertain`] when the shard did not say whether it did.
    pub async fn hand_over(
        self,
        space: SpaceId,
        span: &Span,
        to: ShardId,
    ) -> Result<Version, Error> {
        handover::hand_over(self.shards, space, span, to).await
    }

    /// Carries the keys of `conveyance`, which both its shards of
    /// `space` know their registry holds open, from the one to the
    /// other: the version of the giver at which it gave them.
    ///
    /// It is made in one try. One that fails may leave it for whoever
    /// settles it to find it never made, once its moment passed.
    ///
    /// # Errors
    ///
    /// As [`Coordinator::hand_over`], and [`Error::Failed`] when either
    /// shard is not as the conveyance says it.
    #[cfg(feature = "bft")]
    pub async fn convey(
        self,
        space: SpaceId,
        conveyance: &oleaph_bft::Conveyance,
    ) -> Result<Version, Error> {
        handover::convey(self.shards, space, conveyance).await
    }

    /// Proposes `prepare`, a [`Command::Prepare`] or a [`Command::Ahead`],
    /// on `shard`'s leader, as what `caller` wrote, if it waits for others.
    async fn prepare(self, shard: ShardId, prepare: Command, caller: Option<Caller>) -> Prepared {
        prepared(self.shards.call(shard, proposal(prepare, caller)).await)
    }

    /// A new transaction decided at `primary`, on `shard`, which takes `ttl`.
    fn plan(self, shard: ShardId, primary: Primary, ttl: Duration) -> Plan {
        Plan {
            id: self.shards.next_txn(),
            deadline: self.shards.now().after(ttl),
            shard,
            primary,
            caller: None,
            turn: 0,
        }
    }

    /// Commits `plan`, which is `piece` alone, on the shard `held`, in one
    /// command.
    async fn carry_out_whole(self, plan: Plan, (shard, piece): Placed) -> Ending {
        let (id, primary, deadline) = plan.txn();
        // No client hands keys over in a transaction it drafts.
        let Ok(Some(whole)) = Whole::new(id, primary.clone(), deadline, piece) else {
            return Ending::Out(Transacted::Rejected);
        };
        let call = proposal(Command::Whole(whole), plan.caller);
        let refusal = match self.shards.call(shard, call).await {
            Some(Reply::Applied(Outcome::Decided(at))) => {
                return Ending::Out(Transacted::Committed(at.version()));
            }
            // A shard that keeps no decision commits it as any write.
            Some(Reply::Applied(Outcome::Committed(at))) => {
                return Ending::Out(Transacted::Committed(at));
            }
            Some(Reply::TooLarge) => return Ending::Out(Transacted::Rejected),
            Some(Reply::Grasped(Grasp::Barred(other))) => return Ending::InTheWay(shard, other),
            Some(Reply::Applied(Outcome::Aborted(abort))) => {
                clear(self.shards, shard, &abort).await;
                if !matches!(abort, Abort::Held { .. }) {
                    return Ending::Refused(abort);
                }
                Some(abort)
            }
            _ => None,
        };
        // It may have committed, or may yet, here or where the keys were: this
        // settles whether.
        let abort = Decide::new(id, primary, deadline, Decision::Abort);
        match decide(self.shards, shard, abort, &[]).await {
            Some(Decided::Committed(at)) => Ending::Out(Transacted::Committed(at.version())),
            Some(Decided::Aborted | _) => {
                refusal.map_or(Ending::Out(Transacted::Aborted), Ending::Refused)
            }
            None => Ending::Out(Transacted::Unknown),
        }
    }

    /// Commits `plan` in two phases: sends each of `prepares`, then decides
    /// it at the primary, and tells the other shards.
    async fn carry_out(self, plan: Plan, prepares: Vec<Outgoing>, changed: Changed) -> Ending {
        let answers = self.prepare_all(prepares, plan.caller).await;
        self.conclude(plan, answers, changed).await
    }

    /// As [`Coordinator::carry_out`], but has the shard `first` prepare
    /// before the others, which are shown that it did.
    async fn carry_out_after(
        self,
        plan: Plan,
        (first, prepares): (ShardId, Vec<Outgoing>),
        changed: Changed,
    ) -> Ending {
        let answers = self.prepare_after(&plan, (first, prepares)).await;
        self.conclude(plan, answers, changed).await
    }

    /// What each of `prepares` came to, of a turn of `plan`: the shard `first`
    /// prepares before the others, which are shown that it did.
    async fn prepare_after(
        self,
        plan: &Plan,
        (first, prepares): (ShardId, Vec<Outgoing>),
    ) -> Vec<(ShardId, Prepared)> {
        let (leads, follow): (Vec<_>, Vec<_>) = prepares
            .into_iter()
            .partition(|(shard, ..)| *shard == first);
        let mut answers = self.prepare_all(leads, plan.caller).await;
        let is_held = |(_, answer): &(ShardId, Prepared)| matches!(answer, Prepared::Locked(_));
        if answers.iter().all(is_held) {
            let shown = follow.into_iter().map(|(shard, prepare)| async move {
                let told = (shard, prepare, &[first][..]);
                let reply = grounded(self.shards, told, (plan.id, plan.progress())).await;
                (shard, prepared(reply))
            });
            answers.extend(join_all(shown).await);
        }
        answers
    }

    /// What each of `prepares`, sent at once, came to.
    async fn prepare_all(
        self,
        prepares: Vec<Outgoing>,
        caller: Option<Caller>,
    ) -> Vec<(ShardId, Prepared)> {
        join_all(prepares.into_iter().map(|(shard, prepare)| async move {
            (shard, self.prepare(shard, prepare, caller).await)
        }))
        .await
    }

    /// Decides `plan`, whose shards answered `answers` to its prepares, at
    /// the primary, and tells the other shards: of one that committed and
    /// `changed` keys, behind this answer if the client can
    /// ([`Telling::tell_behind`]). A lock that was in the way is cleared
    /// meanwhile, if it can be, for a later transaction to pass.
    async fn conclude(
        self,
        plan: Plan,
        answers: Vec<(ShardId, Prepared)>,
        changed: Changed,
    ) -> Ending {
        let assurance = self.shards.assurance(plan.primary.space());
        let (id, primary_key, deadline) = plan.txn();
        let others: Vec<ShardId> = answers
            .iter()
            .filter(|(shard, prepared)| *shard != plan.shard && prepared.may_hold())
            .map(|(shard, _)| *shard)
            .collect();
        let proposed = proposed(answers.iter().map(|(_, prepared)| prepared));
        let is_unfit = answers
            .iter()
            .any(|(_, prepared)| *prepared == Prepared::TooLarge);
        let barred = answers.iter().find_map(|(shard, prepared)| match prepared {
            Prepared::Barred(other) => Some(Ending::InTheWay(*shard, *other)),
            Prepared::Locked(_)
            | Prepared::Refused
            | Prepared::TooLarge
            | Prepared::Aborted(_)
            | Prepared::Unknown => None,
        });
        let refusal = answers
            .into_iter()
            .find_map(|(shard, prepared)| Some((shard, prepared.reason()?)));
        let proposal = Decide::new(id, primary_key.clone(), deadline, proposed);
        let clearing = async {
            if let Some((shard, abort)) = &refusal {
                // Boxed: few are refused, and each would hold room for it.
                Box::pin(clear(self.shards, *shard, abort)).await;
            }
        };
        let deciding = async {
            // The primary aborts on no grounds.
            let shown = match proposed {
                Decision::Abort => &[],
                Decision::Commit(_) | Decision::Committed(_) | _ => proving(assurance, &others),
            };
            let asked = (plan.shard, proposal, shown);
            let decided = told(self.shards, asked, plan.progress()).await;
            let decided = (plan.shard, decided?);
            let txn = (id, primary_key, deadline);
            Some(self.end(decided, txn, (others, changed)).await)
        };
        let (ended, ()) = join(deciding, clearing).await;
        // It waits for the other with nothing prepared.
        if let (Some(barred), None | Some(Transacted::Aborted)) = (barred, ended) {
            return barred;
        }
        match (ended, refusal) {
            // The rules that bar a part may keep the abort off the primary
            // too. Nobody commits it: it was never prepared on every shard.
            (Some(Transacted::Aborted), Some((_, abort)))
            | (None, Some((_, abort @ Abort::Barred(_)))) => Ending::Refused(abort),
            // To try again does not help, as it does after other aborts.
            (Some(Transacted::Aborted), None) if is_unfit => Ending::Out(Transacted::Rejected),
            (Some(ended), _) => Ending::Out(ended),
            (None, _) => Ending::Out(Transacted::Unknown),
        }
    }

    /// Tells the `others`, which may hold a part of the transaction `txn`
    /// names, how its primary decided: how it came out.
    async fn end(
        self,
        (primary, decided): (ShardId, Decided),
        (id, key, deadline): (TxnId, Primary, Deadline),
        (others, changed): (Vec<ShardId>, Changed),
    ) -> Transacted {
        let outcome = Decide::new(id, key, deadline, decision(decided));
        let telling = Telling::new((primary, outcome), others, changed);
        if let Decided::Committed(at) = decided {
            telling.tell_behind(self.shards).await;
            return Transacted::Committed(at.version());
        }
        telling.tell(self.shards).await;
        Transacted::Aborted
    }
}

/// A transaction about to commit: what names it, where it is decided, and
/// by when.
#[derive(Debug)]
struct Plan {
    id: TxnId,
    deadline: Deadline,
    shard: ShardId,
    primary: Primary,
    /// The call that wrote it, if it waits for others.
    caller: Option<Caller>,
    /// Which of its [turns](oleaph_storage::Claim::at_turn) is prepared.
    turn: u32,
}

/// A call of an app that waits for what is held for others, and whether it
/// awaited the answer to a request that cannot be taken back.
type Caller = (RequestId, Footing);

/// `command`, which writes what a call of an app wrote, as it goes to a shard:
/// as what `caller` wrote, if it waits for others.
fn proposal(command: Command, caller: Option<Caller>) -> Call {
    match caller {
        Some(caller) => Call::Hold(Box::new(Holding::new(caller, Asked::Write(command)))),
        None => Call::Propose(command),
    }
}

/// How a call of an app that waits for others runs ahead.
#[derive(Debug, Clone)]
pub(crate) struct Turn {
    caller: Caller,
    /// What it had touched as it last sent a request that cannot be taken back.
    paid_for: Option<Touches>,
}

impl Plan {
    /// What each prepare of it says: its id, its primary and its deadline.
    fn txn(&self) -> (TxnId, Primary, Deadline) {
        (self.id, self.primary.clone(), self.deadline)
    }

    /// How far a shard came that prepared its part of this turn.
    const fn progress(&self) -> Progress {
        Progress::Turn(self.turn)
    }
}

/// A transaction across shards being built: what it read and writes on
/// each shard it touched so far, and the spaces it may mix. Dropping
/// it writes nothing.
#[derive(Debug)]
pub struct Across<'shards, S> {
    coordinator: Coordinator<'shards, S>,
    home: SpaceId,
    mixes: BTreeSet<Mix>,
    parts: BTreeMap<ShardId, Part>,
    /// Whose call ran ahead in it, if one did. Boxed, as the transaction
    /// lives in futures that grow with it.
    by: Option<Box<Author>>,
    /// What is to be logged of that call, once the transaction commits.
    logged: Vec<LogEntry>,
    /// Whose turn it is, where that call waits for others.
    turn: Option<Box<Turn>>,
    /// The requests whose answers that call stopped for.
    wanted: Option<Box<Wanted>>,
    waits: Waits,
}

impl<S> Clone for Across<'_, S> {
    fn clone(&self) -> Self {
        Self {
            coordinator: self.coordinator,
            home: self.home,
            mixes: self.mixes.clone(),
            parts: self.parts.clone(),
            by: self.by.clone(),
            logged: self.logged.clone(),
            turn: self.turn.clone(),
            wanted: self.wanted.clone(),
            waits: self.waits,
        }
    }
}

/// What a transaction waits for before it reads a shard: for the shard to
/// be told of transactions this client committed before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waits {
    /// All of them there: it does not know yet what it reads.
    ForAll,
    /// None: it waited for those that matter as it began.
    ForNone,
}

impl Waits {
    /// Waits so for `shard`.
    async fn on(self, shards: &impl Shards, shard: ShardId) {
        if self == Self::ForAll {
            caught_up_on(shards, shard, |_| true).await;
        }
    }
}

/// The app, at the version that it ran, whose call ran ahead in a
/// transaction: each shard checks the parts against the app's area and
/// grants, and the version it has installed.
#[derive(Debug, Clone)]
struct Author {
    app: AppName,
    release: Release,
    /// What the call leaves on its shards besides its writes.
    left: Leaving,
}

impl Author {
    /// `piece`, which the call wrote on `shard`.
    fn sign(&self, piece: Piece, shard: &Shard) -> Piece {
        piece
            .by(self.app.clone(), self.release)
            .leaving(self.left.within(shard.keys()))
    }
}

/// One shard's part: the shard as its leader held it when the transaction
/// first touched it, its space's assurance, and what the transaction
/// read and writes there.
#[derive(Debug, Clone)]
struct Part {
    shard: Shard,
    assurance: Assurance,
    draft: Draft,
    /// The edges it changes, of each the ends the shard holds.
    edges: Vec<EdgeIntent>,
    /// What else it does to the graph the shard holds, and read there: of
    /// each vertex it removes and each call it ran, the shard's share.
    drawn: Vec<EdgeIntents>,
}

impl Part {
    /// Nothing yet, on `shard` as it was at `read_at`.
    const fn new(shard: Shard, assurance: Assurance, read_at: Version) -> Self {
        Self {
            shard,
            assurance,
            draft: Draft::new(read_at),
            edges: Vec::new(),
            drawn: Vec::new(),
        }
    }
}

/// A shard the transaction touched, with its part.
type Touched = (ShardId, Part);

/// How a shard answered a prepare.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Prepared {
    /// It holds the part, locked, which may commit at these moments.
    Locked(Moments),
    /// It refused; the part locked nothing.
    Refused,
    /// The part is too large for its log, and locked nothing.
    TooLarge,
    /// It refused for this reason: a read changed, another transaction
    /// holds a lock in the way, or the transaction was decided already.
    /// The part locked nothing.
    Aborted(Abort),
    /// It refused, as something is held for this call, which awaits an answer.
    /// The part locked nothing.
    Barred(RequestId),
    /// No answer: the part may be locked.
    Unknown,
}

impl Prepared {
    /// Whether the shard may hold the part locked, and so is to be told
    /// how the transaction came out.
    const fn may_hold(&self) -> bool {
        match self {
            Self::Locked(_) | Self::Unknown => true,
            Self::Refused | Self::TooLarge | Self::Aborted(_) | Self::Barred(_) => false,
        }
    }

    /// Why it refused, if it said.
    fn reason(self) -> Option<Abort> {
        match self {
            Self::Aborted(abort) => Some(abort),
            Self::Locked(_) | Self::Refused | Self::TooLarge | Self::Barred(_) | Self::Unknown => {
                None
            }
        }
    }
}

impl<S: Shards> Across<'_, S> {
    /// Lets the transaction span the two spaces `mixed` names, of
    /// different assurances.
    pub fn admit(&mut self, mixed: Mixed) {
        let _new: bool = self.mixes.insert(mixed.0);
    }

    /// The value of `key`, with the transaction's own writes applied.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        self.get_in(self.home, key).await
    }

    /// Sets `key` to `value` when the transaction commits.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn put(&mut self, key: &[u8], value: impl Into<Vec<u8>>) -> Result<(), Error> {
        self.put_in(self.home, key, value).await
    }

    /// Removes `key` when the transaction commits.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn delete(&mut self, key: &[u8]) -> Result<(), Error> {
        self.delete_in(self.home, key).await
    }

    /// The value of `key` of `space`, with the transaction's own
    /// writes applied.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when the client knows no shards of
    /// `space`, [`Error::Unmixed`] when the transaction touched a
    /// space of another assurance without leave to mix the two,
    /// [`Error::Unanswered`] when the key's shard has no leader up,
    /// [`Error::Misrouted`] when it does not hold the key, and
    /// [`Error::Refused`] when it cannot read the version.
    pub async fn get_in(&mut self, space: SpaceId, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let shards = self.coordinator.shards;
        let part = self.part(space, key).await?;
        if let Some(written) = part.draft.written(key) {
            return Ok(written.map(<[u8]>::to_vec));
        }
        let from = (part.shard.id(), part.draft.read_at());
        let (key, value) = value_at(shards, from, key.to_vec()).await?;
        part.draft.note_read(&key);
        Ok(value)
    }

    /// The values of `keys` of `space`, in their order, as
    /// [`Across::get_in`] reads each: one round trip, or two where one of
    /// them is the first read of a shard with a committee.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn get_many_in(
        &mut self,
        space: SpaceId,
        keys: Vec<Vec<u8>>,
    ) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let opened = self.open(space, &keys).await?;
        let shards = self.coordinator.shards;
        let mut values = Vec::with_capacity(keys.len());
        for key in keys {
            let part = self.part(space, &key).await?;
            if let Some(written) = part.draft.written(&key) {
                values.push(Either::Left(ready(Ok(written.map(<[u8]>::to_vec)))));
                continue;
            }
            part.draft.note_read(&key);
            values.push(if let Some(value) = opened.get(&key) {
                Either::Left(ready(Ok(value.clone())))
            } else {
                let from = (part.shard.id(), part.draft.read_at());
                Either::Right(value_at(shards, from, key).map_ok(|(_, value)| value))
            });
        }
        try_join_all(values).await
    }

    /// Starts the parts of the shards that hold `keys` of `space`, all at
    /// once: the values of those keys that it read as it did.
    async fn open(
        &mut self,
        space: SpaceId,
        keys: &[Vec<u8>],
    ) -> Result<BTreeMap<Vec<u8>, Option<Vec<u8>>>, Error> {
        let shards = self.coordinator.shards;
        let mut new: BTreeMap<ShardId, Vec<Vec<u8>>> = BTreeMap::new();
        for key in keys {
            if let Some(shard) = shards.locate(space, key)
                && !self.parts.contains_key(&shard)
            {
                new.entry(shard).or_default().push(key.clone());
            }
        }
        let waits = self.waits;
        let opened = new
            .into_iter()
            .map(|(shard, wanted)| opened(shards, (space, shard), wanted, waits));
        let mut values = BTreeMap::new();
        for (shard, read_at, read) in try_join_all(opened).await? {
            self.start(shard, read_at)?;
            values.extend(read);
        }
        Ok(values)
    }

    /// Sets `key` of `space` to `value` when the transaction commits.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn put_in(
        &mut self,
        space: SpaceId,
        key: &[u8],
        value: impl Into<Vec<u8>>,
    ) -> Result<(), Error> {
        self.put_in_for(space, key, value, Ends::Never).await
    }

    /// Sets `key` of `space` to `value`, which ends as `ends` says, when
    /// the transaction commits.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn put_in_for(
        &mut self,
        space: SpaceId,
        key: &[u8],
        value: impl Into<Vec<u8>>,
        ends: impl Into<Ends>,
    ) -> Result<(), Error> {
        self.part(space, key).await?.draft.put_for(key, value, ends);
        Ok(())
    }

    /// Removes `key` of `space` when the transaction commits.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn delete_in(&mut self, space: SpaceId, key: &[u8]) -> Result<(), Error> {
        self.part(space, key).await?.draft.delete(key);
        Ok(())
    }

    /// The keys of `span` of `space` and their values, in key order,
    /// with the transaction's own writes applied: from each shard the span
    /// crosses. Any write to the span before the transaction commits, even
    /// of a key no one held, aborts it.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn scan_in(&mut self, space: SpaceId, span: &Span) -> Result<Vec<KeyValue>, Error> {
        let pieces = self.scan_each(space, vec![span.clone().into()]).await?;
        Ok(pieces
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .collect())
    }

    /// The entries `window` of `space` asks for, in its order, with the
    /// transaction's own writes applied. Any write to what was read before the
    /// transaction commits, even of a key no one held, aborts it.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn window_in(
        &mut self,
        space: SpaceId,
        window: &Window,
    ) -> Result<Vec<KeyValue>, Error> {
        let order = window.order();
        if window.limit() == Limit::NONE {
            self.touch(space, window.span()).await?;
        }
        let mut entries: Vec<KeyValue> = Vec::new();
        let mut rest = Some(window.span().clone());
        while let Some(left) = rest {
            let limit = entries.iter().fold(window.limit(), |limit, (key, value)| {
                limit.after(key, value)
            });
            let asked = Window::new(left.clone(), order, limit);
            let read = in_order(self.scan_each(space, vec![asked]).await?, order);
            rest = read
                .last()
                .and_then(|(piece, _)| piece.beyond(&left, order));
            entries.extend(read.into_iter().flat_map(|(_, found)| found));
            // It may have written more of them than were read.
            if let Some(full) = window.full(&entries) {
                entries.truncate(full);
                return Ok(entries);
            }
        }
        Ok(entries)
    }

    /// Starts the parts of the shards that hold the keys of `span` in `space`,
    /// all at once.
    async fn touch(&mut self, space: SpaceId, span: &Span) -> Result<(), Error> {
        let shards = self.coordinator.shards;
        let mut held = shards.parts(space, span);
        held.retain(|(_, shard)| !self.parts.contains_key(shard));
        let waits = self.waits;
        let begun = held.iter().map(|(_, shard)| begun(shards, *shard, waits));
        for (shard, read_at) in try_join_all(begun).await? {
            self.start(shard, read_at)?;
        }
        Ok(())
    }

    /// What each of `windows` of `space` finds, with what the transaction
    /// wrote over it, by the pieces of them that lie on a shard each, all
    /// asked for at once: of one with a limit only the piece that comes first
    /// in its order, and of that no more than was read.
    async fn scan_each(
        &mut self,
        space: SpaceId,
        windows: Vec<Window>,
    ) -> Result<Vec<Entries>, Error> {
        let shards = self.coordinator.shards;
        let mut asked = Vec::new();
        for window in windows {
            for (from, piece) in self.pieces(space, &window).await? {
                let own = Window::new(piece, window.order(), window.limit());
                asked.push(entries_at(shards, from, own));
            }
        }
        let found = try_join_all(asked).await?;
        let mut found: Vec<_> = found.into_iter().flatten().collect();
        for (piece, entries) in &mut found {
            let (from, to) = bounds(piece);
            let part = self.part(space, piece.start()).await?;
            *entries = part.draft.scan(from, to, std::mem::take(entries));
        }
        Ok(found)
    }

    /// The pieces of what `window` asks for that lie on a shard each, with
    /// where to read each: of one with a limit, the first in its order.
    async fn pieces(
        &mut self,
        space: SpaceId,
        window: &Window,
    ) -> Result<Vec<((ShardId, Version), Span)>, Error> {
        let (all, order) = (window.limit() == Limit::NONE, window.order());
        let mut left = Some(window.span().clone());
        if !all && order == Order::Descending {
            // The last piece, as far as the client knows the shards.
            let shards = self.coordinator.shards;
            let known = shards.parts(space, window.span()).pop();
            left = known.map(|(piece, _)| piece).or(left);
        }
        let mut pieces = Vec::new();
        while let Some(span) = left {
            let part = self.part(space, span.start()).await?;
            let Some((piece, rest)) = part.shard.keys().head(&span) else {
                return Err(Error::Misrouted(Box::new(part.shard.clone())));
            };
            pieces.push(((part.shard.id(), part.draft.read_at()), piece));
            left = rest.filter(|_| all || order == Order::Descending);
        }
        if !all {
            pieces = pieces.pop().into_iter().collect();
        }
        Ok(pieces)
    }

    /// Runs `call` of `space` ahead, on the keys the transaction reads,
    /// with `kept`'s body and fuel: what it replied, its writes made the
    /// transaction's own, or why it could not run. Where it reads a key, a
    /// span or a vertex the transaction did not read yet, the transaction
    /// reads it from its shard and runs the call again: the call is
    /// deterministic, so the runs agree on what they read before. The
    /// commit fails if any read changed before it.
    ///
    /// It finds the graph as it is, without what the transaction changes
    /// there already.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when the call makes more reads than it may, 4096;
    /// and as [`Across::get_in`].
    pub async fn run_in(
        &mut self,
        space: SpaceId,
        call: &oleaph_storage::Call,
        kept: &oleaph_storage::Kept,
    ) -> Result<Result<oleaph_storage::Interpreted, Abort>, Error> {
        let ran = self
            .run_on(Scout::default(), (space, call), (kept, None))
            .await?;
        Ok(ran.map(Metered::into_reply))
    }

    /// Takes out what is to be logged of the call that ran ahead in it, and
    /// the first of the shards it touched.
    fn take_logged(&mut self) -> Option<(ShardId, Vec<LogEntry>)> {
        let shard = *self.parts.first_key_value()?.0;
        Some((shard, std::mem::take(&mut self.logged)))
    }

    /// The requests whose answers the call that ran ahead in it stopped for, and
    /// what it touched on each shard, if it did.
    fn into_wanted(mut self) -> Option<(Box<Wanted>, Vec<Placed>)> {
        let wanted = self.wanted.take()?;
        let parts = self.parts.into_iter();
        let placed = parts.map(|(shard, part)| (shard, part.draft.into_part(part.shard.space())));
        Some((wanted, placed.collect()))
    }

    /// Notes that the call stopped for the answers to `wanted`, where `touched`
    /// tells what it touched: also on the shard of its first key, which tells
    /// where its app may send them.
    async fn await_answers(
        &mut self,
        (space, home): (SpaceId, &[u8]),
        (wanted, touched): (&Wanted, &Touches),
    ) -> Result<(), Error> {
        let _home = self.part(space, home).await?;
        for key in touched.written() {
            self.delete_in(space, key).await?;
        }
        self.wanted = Some(Box::new(wanted.clone()));
        Ok(())
    }

    /// Runs `call` as [`Across::run_in`] does, on what `scout` holds, and on the
    /// results that `finds` finds, if anything does: they are for the caller to
    /// see right still.
    async fn run_on(
        &mut self,
        mut scout: Scout,
        (space, call): (SpaceId, &oleaph_storage::Call),
        (kept, finds): (&oleaph_storage::Kept, Option<&Finds>),
    ) -> Result<Result<Metered, Abort>, Error> {
        let now = self.coordinator.shards.now();
        let mut nowhere = |_read: &GraphRead| Err(Abort::Ungraphed);
        for _ in 0..MOST_RUNS {
            let (ran, drawn) = match run_apart(call, now, (&mut scout, &mut nowhere), kept) {
                Ok(Ok(ran)) => ran,
                Ok(Err(abort)) => return Ok(Err(abort)),
                Err(Missing::Result(question)) => {
                    let finds = finds.ok_or(Error::Uncertain)?;
                    finds.find(question).await;
                    continue;
                }
                Err(missing) => {
                    self.supply(space, (&mut scout, missing)).await?;
                    continue;
                }
            };
            if let Some(wanted) = ran.wanted() {
                let on = (space, call.home());
                self.await_answers((on.0, &on.1), (wanted, ran.touches()))
                    .await?;
                return Ok(Err(Abort::Wanting));
            }
            let paid_for = self.turn.as_ref().and_then(|turn| turn.paid_for.as_ref());
            let late = paid_for.and_then(|held| kept.late((call, now), (ran.touches(), held)));
            self.logged = ran.logged().cloned().into_iter().chain(late).collect();
            let burned = ran.burned();
            let (reply, writes, asked, stopped) = ran.into_parts();
            if let Some(abort) = stopped {
                return Ok(Err(abort));
            }
            self.write_in(space, &writes).await?;
            self.draw_in(space, &drawn).await?;
            let left = Leaving::of(call, &reply, asked);
            for home in left.homes() {
                let _part = self.part(space, &home).await?;
            }
            if let (Some(app), Some(release)) = (call.app_name().cloned(), kept.release()) {
                self.by = Some(Box::new(Author { app, release, left }));
            }
            return Ok(Ok(Metered::new(reply, burned)));
        }
        Err(too_many())
    }

    /// Reads `missing` of `space` for a call that runs on `read`.
    async fn supply(
        &mut self,
        space: SpaceId,
        (read, missing): (&mut Scout, Missing),
    ) -> Result<(), Error> {
        match missing {
            Missing::Keys(keys) => {
                for (key, value) in self.get_each(space, keys).await? {
                    read.read(key, value);
                }
            }
            Missing::Windows(windows) => {
                for (piece, entries) in self.scan_each(space, windows).await? {
                    read.scanned(&piece, entries);
                }
            }
            Missing::Graph(reads) => {
                for (asked, finding) in self.look_each(space, reads).await? {
                    read.looked(asked, finding);
                }
            }
            Missing::Listed(roster) => {
                let runs = self.coordinator.shards.partitions(space);
                let pages = runs.iter().filter_map(|(run, _)| roster.within(run));
                let unread = pages.filter(|page| !read.has_listed(page)).collect();
                for (page, listed) in self.list_each(space, unread).await? {
                    read.listed(page, listed);
                }
            }
            // No shard keeps it.
            Missing::Result(_) => {}
        }
        Ok(())
    }

    /// The vertices each of `pages`, all of one shard's partitions, finds of
    /// the graph of `space` now, all asked for at once.
    async fn list_each(
        &mut self,
        space: SpaceId,
        pages: Vec<Roster>,
    ) -> Result<Vec<(Roster, Vec<GlobalVertexId>)>, Error> {
        let shards = self.coordinator.shards;
        let mut held = Vec::with_capacity(pages.len());
        for page in pages {
            held.push((self.holder(space, *page.partitions().start()).await?, page));
        }
        let asked = held
            .into_iter()
            .map(|(shard, page)| listed_at(shards, shard, page));
        try_join_all(asked).await
    }

    /// What each of `keys` of `space` holds, as [`Across::get_in`] finds
    /// it, all asked for at once.
    async fn get_each(&mut self, space: SpaceId, keys: Vec<Vec<u8>>) -> Result<Vec<Valued>, Error> {
        let shards = self.coordinator.shards;
        let (mut found, mut asked) = (Vec::with_capacity(keys.len()), Vec::new());
        for key in keys {
            let part = self.part(space, &key).await?;
            if let Some(written) = part.draft.written(&key) {
                let value = written.map(<[u8]>::to_vec);
                found.push((key, value));
            } else {
                part.draft.note_read(&key);
                let from = (part.shard.id(), part.draft.read_at());
                asked.push(value_at(shards, from, key));
            }
        }
        found.extend(try_join_all(asked).await?);
        Ok(found)
    }

    /// What each of `reads` finds of the graph of `space` now, all asked
    /// for at once.
    async fn look_each(
        &mut self,
        space: SpaceId,
        reads: Vec<GraphRead>,
    ) -> Result<Vec<(GraphRead, Finding)>, Error> {
        let mut held = Vec::with_capacity(reads.len());
        for read in reads {
            held.push((self.holder(space, read.vgp()).await?, read));
        }
        let shards = self.coordinator.shards;
        let asked = held.into_iter().map(|(shard, read)| async move {
            let reply = glance(shards, shard, Call::LatestGraph(read)).await?;
            if let Reply::Graph(finding) = reply {
                Ok((read, finding))
            } else {
                Err(Error::of(reply))
            }
        });
        try_join_all(asked).await
    }

    /// The shards it touched, in the order of their keys, each with its
    /// part.
    fn into_touched(self) -> Vec<Touched> {
        let mut touched: Vec<Touched> = self.parts.into_iter().collect();
        touched.sort_by(|(_, one), (_, other)| one.shard.start().cmp(other.shard.start()));
        touched
    }

    /// Makes `writes` to `space` the transaction's own.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn write_in(&mut self, space: SpaceId, writes: &WriteBatch) -> Result<(), Error> {
        for op in writes.ops() {
            if let KvOp::Put { key, value, ends } = op {
                self.put_in_for(space, key, value.clone(), *ends).await?;
            } else {
                self.delete_in(space, op.key()).await?;
            }
        }
        Ok(())
    }

    /// Changes an edge of the graph of `space` as `edge` says, a
    /// change of both its ends, with the transaction: on the shard that
    /// holds both, or each end on its own. The transaction commits only if
    /// the edge can be changed so: its vertices are there, and an edge to
    /// remove is: of several alike, each removal takes one, and those there
    /// before go before those the transaction adds.
    ///
    /// # Errors
    ///
    /// [`Error::Failed`] when a partition names no slot, and as
    /// [`Across::get`].
    pub async fn change_edge_in(&mut self, space: SpaceId, edge: EdgeIntent) -> Result<(), Error> {
        let [leaving, entering] = edge.halves();
        let from = self.holder(space, edge.ends().from().vgp()).await?;
        let to = self.holder(space, edge.ends().to().vgp()).await?;
        let changes = if from == to {
            vec![(from, edge)]
        } else {
            vec![(from, leaving), (to, entering)]
        };
        for (shard, change) in changes {
            if let Some(part) = self.parts.get_mut(&shard) {
                part.edges.push(change);
            }
        }
        Ok(())
    }

    /// Removes a vertex of the graph of `space` as `removal` says, with
    /// every edge at it, with the transaction: on each shard, from the
    /// partitions of it held there. The transaction commits only if the
    /// vertex is there and its edges lead to no other partition. One that
    /// changes an edge of the vertex besides is [`Transacted::Rejected`].
    ///
    /// # Errors
    ///
    /// As [`Across::change_edge_in`].
    pub async fn remove_vertex_in(
        &mut self,
        space: SpaceId,
        removal: &Removal,
    ) -> Result<(), Error> {
        self.draw_in(space, &EdgeIntents::from(removal.clone()))
            .await
    }

    /// Makes `drawn`, changes to the graph of `space` and what was read
    /// there for them, the transaction's own: on each shard, those of the
    /// partitions it holds.
    pub(crate) async fn draw_in(
        &mut self,
        space: SpaceId,
        drawn: &EdgeIntents,
    ) -> Result<(), Error> {
        let reached: BTreeSet<Vgp> = drawn.reached().map(|vgps| *vgps.start()).collect();
        let mut held: BTreeMap<ShardId, BTreeSet<Vgp>> = BTreeMap::new();
        for vgp in reached {
            let shard = self.holder(space, vgp).await?;
            let _new: bool = held.entry(shard).or_default().insert(vgp);
        }
        for (shard, vgps) in held {
            if let Some(part) = self.parts.get_mut(&shard) {
                part.drawn.push(drawn.share(|vgp| vgps.contains(&vgp)));
            }
        }
        Ok(())
    }

    /// The shard that holds partition `vgp`, with a part in the
    /// transaction.
    async fn holder(&mut self, space: SpaceId, vgp: Vgp) -> Result<ShardId, Error> {
        let start = partition_start(vgp)?;
        Ok(self.part(space, &start).await?.shard.id())
    }

    /// Whether all that the transaction read stood at one moment, without
    /// writing anything: `Committed` if so. Each shard is read at a moment of
    /// its own, so what was read from several may not fit together until this
    /// says so; what one holds always does.
    ///
    /// # Errors
    ///
    /// As [`Across::try_commit`].
    pub async fn try_verify(mut self) -> Result<Transacted, Error> {
        let mut parts = self.parts.values_mut();
        if let (Some(only), None) = (parts.next(), parts.next()) {
            return Ok(Transacted::Committed(only.draft.read_at()));
        }
        self.forget_writes();
        self.try_commit().await
    }

    /// Ends it: commits what it writes, or, when it writes no key, says whether
    /// what it read stood at one moment, as [`Across::try_verify`] does.
    ///
    /// # Errors
    ///
    /// As [`Across::try_commit`].
    pub async fn try_end(self) -> Result<Transacted, Error> {
        if self.writes() {
            self.try_commit().await
        } else {
            self.try_verify().await
        }
    }

    /// Has it write no key, whatever it was told to write so far.
    pub fn forget_writes(&mut self) {
        for part in self.parts.values_mut() {
            part.draft.forget_writes();
        }
    }

    /// Whether it read or changes anything so far.
    #[must_use]
    pub(crate) fn is_begun(&self) -> bool {
        !self.parts.is_empty()
    }

    /// Has whoever hears what `space` is told hear `message` once the
    /// transaction commits, and only if it does.
    ///
    /// It is decided where `space` is told all such, so that they come in the
    /// order in which their transactions did.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`], and [`Error::TooLarge`] when `message` is longer
    /// than one can be.
    pub(crate) async fn tell_in(&mut self, space: SpaceId, message: Vec<u8>) -> Result<(), Error> {
        let home = group::catalog();
        let told = oleaph_storage::Telling::new(home.clone(), message).ok_or(Error::TooLarge)?;
        self.part(space, &home).await?.draft.tell(told);
        Ok(())
    }

    /// Whether it writes any key so far.
    fn writes(&self) -> bool {
        let mut parts = self.parts.values();
        parts.any(|part| part.draft.first_write().is_some())
    }

    /// Commits the transaction in two phases, with this client as its
    /// coordinator. `Committed` carries the version of the commit on the
    /// primary.
    pub async fn commit(self) -> Transacted {
        self.try_commit().await.unwrap_or(Transacted::Aborted)
    }

    /// Commits the transaction as [`Across::commit`] does, and tells an
    /// abort that running it again would only repeat from one it may pass.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] for [`Abort::Unheard`], when a shard could never
    /// be shown how the transaction ended. It wrote nothing then.
    pub async fn try_commit(self) -> Result<Transacted, Error> {
        match self.settle().await {
            Ending::Out(transacted) => Ok(transacted),
            Ending::Refused(Abort::Barred(why)) => Ok(Transacted::Barred(why)),
            Ending::Refused(abort @ Abort::Unheard(_)) => Err(Error::Refused(abort)),
            Ending::Refused(_) | Ending::InTheWay(..) => Ok(Transacted::Aborted),
        }
    }

    /// Commits the transaction as [`Across::commit`] does, and tells why
    /// a shard refused its part, if one did.
    pub(crate) async fn settle(self) -> Ending {
        let Some((shard, primary)) = primary(&self.parts) else {
            return Ending::Out(Transacted::Committed(Version::ZERO));
        };
        let ttl = self.parts.values().map(|part| lock_ttl(part.assurance));
        let ttl = ttl.max().unwrap_or(LOCK_TTL);
        let mut plan = self.coordinator.plan(shard, primary, ttl);
        plan.caller = self.turn.as_ref().map(|turn| turn.caller);
        self.settle_by(plan).await
    }

    /// Commits the transaction, which changes a graph alone: that it did, or
    /// why the graph refused, or else why other work was in the way, to try
    /// again.
    ///
    /// # Errors
    ///
    /// [`Error::Uncertain`] when it may have committed or not, and
    /// [`Error::Refused`] when trying again does not help.
    pub(crate) async fn settle_graph(self) -> Result<Result<Result<(), Refusal>, Error>, Error> {
        match self.settle().await {
            Ending::Out(Transacted::Committed(_)) => Ok(Ok(Ok(()))),
            Ending::Out(Transacted::Unknown) => Err(Error::Uncertain),
            Ending::Out(Transacted::Barred(why)) | Ending::Refused(Abort::Barred(why)) => {
                Err(Error::Refused(why.into()))
            }
            Ending::Refused(Abort::Graph(refusal)) => Ok(Ok(Err(refusal))),
            Ending::Refused(abort @ (Abort::Held { .. } | Abort::Locked { .. })) => {
                Ok(Err(Error::Refused(abort)))
            }
            Ending::Refused(abort @ Abort::Unheard(_)) => Err(Error::Refused(abort)),
            Ending::Out(Transacted::Rejected) => Err(Error::TooLarge),
            Ending::Out(Transacted::Aborted) | Ending::Refused(_) | Ending::InTheWay(..) => {
                Ok(Err(Error::Contended))
            }
        }
    }

    /// As [`Across::settle`], decided where `lock` says and by when, and
    /// known by its id: whoever knows them can settle it too.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`], from the shard that is to decide it. It wrote
    /// nothing then.
    pub(crate) async fn settle_as(mut self, lock: Lock) -> Result<Ending, Error> {
        let primary = lock.primary().clone();
        let deciding = self.part(primary.space(), primary.key()).await?;
        let shard = deciding.shard.id();
        let plan = Plan {
            turn: 0,
            id: lock.id(),
            deadline: lock.deadline(),
            shard,
            primary,
            caller: None,
        };
        Ok(self.settle_by(plan).await)
    }

    /// Commits the transaction as `plan` says.
    async fn settle_by(self, plan: Plan) -> Ending {
        let Self {
            coordinator,
            parts,
            by,
            ..
        } = self;
        let Some((outline, pieces)) = outline(parts, by.as_deref()) else {
            return Ending::Out(Transacted::Rejected);
        };
        let pieces = match <[Placed; 1]>::try_from(pieces) {
            Ok([whole]) => return coordinator.carry_out_whole(plan, whole).await,
            Err(several) => several,
        };
        let mut changed = Changed::default();
        let prepares = pieces
            .into_iter()
            .map(|(shard, piece)| {
                let (id, primary, deadline) = plan.txn();
                changed.add(&piece);
                let prepare = Prepare::new(id, primary, deadline, outline.clone(), piece);
                (shard, Command::Prepare(prepare))
            })
            .collect();
        coordinator.carry_out(plan, prepares, changed).await
    }

    /// Starts the part of `shard`, which was read at `read_at`. If the
    /// transaction touched it before, all that it read there must have stood
    /// since the earlier of the two.
    pub(crate) fn start(&mut self, shard: Shard, read_at: Version) -> Result<(), Error> {
        let space = shard.space();
        let assurance = self.coordinator.shards.assurance(space);
        let assurance = assurance.ok_or(Error::Unmapped(space))?;
        self.admits(space, assurance)?;
        let part = self.parts.entry(shard.id());
        let part = part.or_insert_with(|| Part::new(shard, assurance, read_at));
        part.draft.stand_since(read_at);
        Ok(())
    }

    /// Notes that `key` of `space` was read, as of when the part of its
    /// shard started: a write to it since fails the commit.
    pub(crate) async fn note_read(&mut self, space: SpaceId, key: &[u8]) -> Result<(), Error> {
        self.part(space, key).await?.draft.note_read(key);
        Ok(())
    }

    /// Notes that the keys of `span` in `space`, which one shard held,
    /// were read, as [`Across::note_read`] does one: a write of any of them
    /// since, a new one too, fails the commit.
    pub(crate) async fn note_span(&mut self, space: SpaceId, span: &Span) -> Result<(), Error> {
        let part = self.part(space, span.start()).await?;
        let (start, end) = bounds(span);
        if !part.shard.keys().holds(start, end) {
            return Err(Error::Misrouted(Box::new(part.shard.clone())));
        }
        part.draft.note_range(start, end);
        Ok(())
    }

    /// The part of the shard that holds `key` of `space`, started
    /// when the transaction first touches the shard.
    async fn part(&mut self, space: SpaceId, key: &[u8]) -> Result<&mut Part, Error> {
        let shards = self.coordinator.shards;
        let unmapped = || Error::Unmapped(space);
        let assurance = shards.assurance(space).ok_or_else(unmapped)?;
        let shard = shards.locate(space, key).ok_or_else(unmapped)?;
        self.admits(space, assurance)?;
        let part = match self.parts.entry(shard) {
            Entry::Occupied(part) => part.into_mut(),
            Entry::Vacant(vacant) => {
                let (held, read_at) = begun(shards, shard, self.waits).await?;
                vacant.insert(Part::new(held, assurance, read_at))
            }
        };
        if part.shard.space() != space || !part.shard.keys().contains(key) {
            let _shards = shards.refresh_of(space).await;
            return Err(Error::Misrouted(Box::new(part.shard.clone())));
        }
        Ok(part)
    }

    /// Whether the transaction may touch `space`, kept as `assurance`
    /// says: each space it touched of another assurance must have
    /// leave to mix with it.
    fn admits(&self, space: SpaceId, assurance: Assurance) -> Result<(), Error> {
        let unmixed = self.parts.values().find_map(|part| {
            let mix = Mix::new(part.shard.space(), space)?;
            let mixes = part.assurance != assurance;
            (mixes && !self.mixes.contains(&mix)).then_some(mix)
        });
        unmixed.map_or(Ok(()), |mix| Err(Error::Unmixed(mix)))
    }
}

/// A shard, the version a transaction reads it at, and what some keys held.
type Opened = (Shard, Version, Vec<(Vec<u8>, Option<Vec<u8>>)>);

/// `shard` of `space` as a transaction that wants `keys` of it begins to read
/// it, as [`begun`]. The leader of a crash fault tolerant one reads the keys as
/// it does.
async fn opened(
    shards: &impl Shards,
    (space, shard): (SpaceId, ShardId),
    keys: Vec<Vec<u8>>,
    waits: Waits,
) -> Result<Opened, Error> {
    let known = keys.first().and_then(|key| shards.located(space, key));
    let led = shards.assurance(space) == Some(Assurance::Cft) && keys.len() <= MOST_LATEST;
    let Some(known) = known.filter(|known| led && known.id() == shard) else {
        let (held, read_at) = begun(shards, shard, waits).await?;
        return Ok((held, read_at, Vec::new()));
    };
    waits.on(shards, shard).await;
    let latest = Call::Latest(keys.clone(), Quota::MOST);
    let reply = glance(shards, shard, latest).await?;
    let Reply::Values(at, values) = reply else {
        return Err(Error::of(reply));
    };
    let values = keys.into_iter().zip(values).collect();
    // Read as of a moment, which tells no version of the shard.
    if at == Version::ZERO {
        let (held, read_at) = begun(shards, shard, waits).await?;
        return Ok((held, read_at, values));
    }
    Ok((known, at, values))
}

/// `read`, whose pieces and their entries come in ascending order, in `order`.
fn in_order(read: Vec<Entries>, order: Order) -> Vec<Entries> {
    match order {
        Order::Ascending => read,
        Order::Descending => {
            let back = read.into_iter().rev();
            back.map(|(piece, found)| (piece, found.into_iter().rev().collect()))
                .collect()
        }
    }
}

/// What `shard` holds, and the version a transaction that begins to read it
/// does so at, which `waits` for what this client committed before.
async fn begun(
    shards: &impl Shards,
    shard: ShardId,
    waits: Waits,
) -> Result<(Shard, Version), Error> {
    waits.on(shards, shard).await;
    match shards.call(shard, Call::Begin).await {
        Some(Reply::Begun { shard, at }) => Ok((shard, at)),
        Some(other) => Err(Error::of(other)),
        None => Err(Error::Unanswered),
    }
}

/// A part as it goes to its shard.
pub(crate) type Placed = (ShardId, Piece);

/// The command that prepares a part, as it goes to its shard.
type Outgoing = (ShardId, Command);

/// Where the keys beside `vgp` begin, which tells its shard.
pub(crate) fn partition_start(vgp: Vgp) -> Result<[u8; 6], Error> {
    let start = vgp.is_one().then(|| beside(vgp));
    start.ok_or_else(|| Error::Failed("a partition beyond the last".to_owned()))
}

/// The outline of a transaction with `parts`, and each part as it goes
/// to its shard, unless a part is too large to encode, or changes an edge
/// of a vertex it removes.
/// A call of an app wrote each part, if `by` names it.
fn outline(parts: BTreeMap<ShardId, Part>, by: Option<&Author>) -> Option<(Outline, Vec<Placed>)> {
    let pieces: Vec<Placed> = parts
        .into_iter()
        .map(|(id, part)| {
            let edges = part
                .drawn
                .into_iter()
                .try_fold(part.edges.into_iter().collect(), EdgeIntents::and)?;
            let piece = part.draft.into_part(part.shard.space());
            let piece = piece.changing(edges);
            let piece = match by {
                Some(author) => author.sign(piece, &part.shard),
                None => piece,
            };
            Some((id, piece))
        })
        .collect::<Option<_>>()?;
    let digests: Vec<PartDigest> = pieces
        .iter()
        .map(|(_, piece)| piece.digest().ok())
        .collect::<Option<_>>()?;
    Some((Outline::of(digests)?, pieces))
}

/// What to tell the primary once every part was answered as `answers`
/// say: to commit at the moments every part may, when each is locked, or
/// else to abort.
fn proposed<'answers>(answers: impl IntoIterator<Item = &'answers Prepared>) -> Decision {
    answers
        .into_iter()
        .try_fold(
            Moments::since(Deadline::ZERO),
            |all, prepared| match prepared {
                Prepared::Locked(moments) => Some(all.and(*moments)),
                Prepared::Refused
                | Prepared::TooLarge
                | Prepared::Aborted(_)
                | Prepared::Barred(_)
                | Prepared::Unknown => None,
            },
        )
        .map_or(Decision::Abort, Decision::Commit)
}

/// How a shard answered a prepare with `reply`.
fn prepared(reply: Option<Reply>) -> Prepared {
    match reply {
        Some(Reply::Applied(Outcome::Prepared { moments, .. })) => Prepared::Locked(moments),
        Some(Reply::Applied(Outcome::Decided(at))) => Prepared::Locked(Moments::past(at.moment())),
        Some(Reply::Applied(Outcome::Aborted(abort))) => Prepared::Aborted(abort),
        Some(Reply::Misrouted(_)) => Prepared::Refused,
        Some(Reply::Grasped(Grasp::Barred(other))) => Prepared::Barred(other),
        Some(Reply::TooLarge) => Prepared::TooLarge,
        _ => Prepared::Unknown,
    }
}

/// The primary of a transaction with `parts`: where it tells something, or
/// else the shard and the first key it writes, or, when it writes nothing, the start of the first shard it
/// read. When it mixes spaces of both assurances, it is decided on
/// the crash fault tolerant side, so only those parts are looked at: a
/// crash fault tolerant shard proves nothing, so a Byzantine fault
/// tolerant primary could never be shown its parts prepared, while a
/// Byzantine fault tolerant shard takes the coordinator's word for a
/// primary in a space it is let mix with. `None` when it touched no
/// shard.
fn primary(parts: &BTreeMap<ShardId, Part>) -> Option<(ShardId, Primary)> {
    let is_trusted = |part: &Part| part.assurance == Assurance::Cft;
    if parts.values().any(is_trusted) {
        first(parts.iter().filter(|(_, part)| is_trusted(part)))
    } else {
        first(parts.iter())
    }
}

/// Where `parts` tell something, or else the first key that they write, with
/// its shard, or, when they write nothing, the start of the first of them.
fn first<'parts>(
    parts: impl Iterator<Item = (&'parts ShardId, &'parts Part)> + Clone,
) -> Option<(ShardId, Primary)> {
    let at = |id: &ShardId, part: &Part, key: &[u8]| (*id, Primary::new(part.shard.space(), key));
    let told = |(id, part): (&ShardId, &Part)| Some(at(id, part, part.draft.told_at()?));
    let written = |(id, part): (&ShardId, &Part)| Some(at(id, part, part.draft.first_write()?));
    let first = parts.clone().find_map(told);
    let first = first.or_else(|| parts.clone().find_map(written));
    first.or_else(|| {
        let (id, part) = { parts }.next()?;
        Some(at(id, part, part.shard.start()))
    })
}

#[cfg(test)]
mod tests;
