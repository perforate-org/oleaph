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
//! A transaction may span namespaces. Namespaces alike in assurance mix
//! freely; a crash fault tolerant one and a Byzantine fault tolerant one
//! mix only with the leave the registry gives that pair, a [`Mixed`]. The
//! transaction is then decided on the crash fault tolerant side, and is
//! only as safe as that side, whose operator it trusts: the Byzantine
//! fault tolerant shards take the coordinator's word for it, as their
//! committees agreed to when the namespaces were let mix.
//!
//! A Byzantine fault tolerant shard may ask for proofs before it decides
//! a part it holds prepared: the coordinator then gathers them from the
//! other shards, as their members prove where the transaction stands, and
//! offers the decision again with them.

pub(crate) mod ahead;
pub(crate) mod collect;
pub(crate) mod glance;
mod handover;
mod passing;
mod pieces;
pub(crate) mod resolve;
pub(crate) mod telling;

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use futures_util::future::{join, join_all, try_join_all};
use oleaph_codec::Order;
use oleaph_graph::{
    EdgeIntent, EdgeIntents, Finding, GlobalVertexId, GraphRead, Removal, Roster, Vgp,
};
use oleaph_meta::{Assurance, Mix};
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::group::Slot as KeySlot;
use oleaph_storage::{
    Abort, AppName, Command, Deadline, Decide, Decided, Decision, Digest, Draft, KeyValue, KvOp,
    Leaving, Lifetime, Limit, Lock, Missing, Outcome, Outline, Part as Piece, PartDigest, Prepare,
    Primary, Scout, Span, TxnId, Version, Whole, Window, WriteBatch, run_apart,
};

use self::ahead::too_many;
use self::glance::glance;
use self::pieces::{Entries, Valued, entries_at, value_at};
use self::resolve::{clear, decide, decision, grounded, proving};
use self::telling::{Telling, caught_up, caught_up_on};
use crate::remote::{AsOf, Call, Look, Progress, Reply, Sight, bounds};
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
    /// It never reached the log: no leader took it, or a read failed.
    Rejected,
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
}

/// Leave for one transaction to span two namespaces of different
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
    /// are keys of `namespace` unless named in another.
    #[must_use]
    pub const fn begin(self, namespace: NamespaceId) -> Across<'shards, S> {
        Across {
            coordinator: self,
            home: namespace,
            mixes: BTreeSet::new(),
            parts: BTreeMap::new(),
            by: None,
            waits: Waits::ForAll,
        }
    }

    /// As [`Coordinator::begin`], for a transaction that is `call` alone, once
    /// the shards are told of what this client changed that `call` may touch.
    async fn begin_for(
        self,
        namespace: NamespaceId,
        call: &oleaph_storage::Call,
    ) -> Across<'shards, S> {
        caught_up(self.shards, |_, changed| changed.meets_call(call)).await;
        Across {
            waits: Waits::ForNone,
            ..self.begin(namespace)
        }
    }

    /// Hands `span` of `namespace` over from the shard that holds it to
    /// the shard `to`: the version of the shard it came from at which it
    /// did.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when the client knows no shards of `namespace`,
    /// [`Error::Failed`] when it is Byzantine fault tolerant, or the shard
    /// does not hold all of the span and more, or `to` is not one to take
    /// it; [`Error::Refused`] or [`Error::Contended`] when other work kept
    /// being in the way, and the span stays where it was; and
    /// [`Error::Uncertain`] when the shard did not say whether it did.
    pub async fn hand_over(
        self,
        namespace: NamespaceId,
        span: &Span,
        to: ShardId,
    ) -> Result<Version, Error> {
        handover::hand_over(self.shards, namespace, span, to).await
    }

    /// Carries the keys of `conveyance`, which both its shards of
    /// `namespace` know their registry holds open, from the one to the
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
        namespace: NamespaceId,
        conveyance: &oleaph_bft::Conveyance,
    ) -> Result<Version, Error> {
        handover::convey(self.shards, namespace, conveyance).await
    }

    /// Proposes `prepare`, a [`Command::Prepare`] or a [`Command::Ahead`],
    /// on `shard`'s leader.
    async fn prepare(self, shard: ShardId, prepare: Command) -> Prepared {
        prepared(self.shards.call(shard, Call::Propose(prepare)).await)
    }

    /// A new transaction decided at `primary`, on `shard`, which takes `ttl`.
    fn plan(self, shard: ShardId, primary: Primary, ttl: Duration) -> Plan {
        Plan {
            id: self.shards.next_txn(),
            deadline: self.shards.now().after(ttl),
            shard,
            primary,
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
        let call = Call::Propose(Command::Whole(whole));
        let refusal = match self.shards.call(shard, call).await {
            Some(Reply::Applied(Outcome::Decided(at))) => {
                return Ending::Out(Transacted::Committed(at.version()));
            }
            // A shard that keeps no decision commits it as any write.
            Some(Reply::Applied(Outcome::Committed(at))) => {
                return Ending::Out(Transacted::Committed(at));
            }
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
        let answers = self.prepare_all(prepares).await;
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
        let (leads, follow): (Vec<_>, Vec<_>) = prepares
            .into_iter()
            .partition(|(shard, ..)| *shard == first);
        let mut answers = self.prepare_all(leads).await;
        let is_held = |(_, answer): &(ShardId, Prepared)| matches!(answer, Prepared::Locked(_));
        if answers.iter().all(is_held) {
            let shown = follow.into_iter().map(|(shard, prepare)| async move {
                let told = (shard, prepare, &[first][..]);
                let reply = grounded(self.shards, told, (plan.id, Progress::Prepared)).await;
                (shard, prepared(reply))
            });
            answers.extend(join_all(shown).await);
        }
        self.conclude(plan, answers, changed).await
    }

    /// What each of `prepares`, sent at once, came to.
    async fn prepare_all(self, prepares: Vec<Outgoing>) -> Vec<(ShardId, Prepared)> {
        join_all(
            prepares
                .into_iter()
                .map(|(shard, prepare)| async move { (shard, self.prepare(shard, prepare).await) }),
        )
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
        let assurance = self.shards.assurance(plan.primary.namespace());
        let (id, primary_key, deadline) = plan.txn();
        let others: Vec<ShardId> = answers
            .iter()
            .filter(|(shard, prepared)| *shard != plan.shard && prepared.may_hold())
            .map(|(shard, _)| *shard)
            .collect();
        let proposed = proposed(answers.iter().map(|(_, prepared)| prepared));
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
            let decided = decide(self.shards, plan.shard, proposal, shown).await;
            let decided = (plan.shard, decided?);
            let txn = (id, primary_key, deadline);
            Some(self.end(decided, txn, (others, changed)).await)
        };
        let (ended, ()) = join(deciding, clearing).await;
        match (ended, refusal) {
            (Some(Transacted::Aborted), Some((_, abort))) => Ending::Refused(abort),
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
}

impl Plan {
    /// What each prepare of it says: its id, its primary and its deadline.
    fn txn(&self) -> (TxnId, Primary, Deadline) {
        (self.id, self.primary.clone(), self.deadline)
    }
}

/// A transaction across shards being built: what it read and writes on
/// each shard it touched so far, and the namespaces it may mix. Dropping
/// it writes nothing.
#[derive(Debug)]
pub struct Across<'shards, S> {
    coordinator: Coordinator<'shards, S>,
    home: NamespaceId,
    mixes: BTreeSet<Mix>,
    parts: BTreeMap<ShardId, Part>,
    /// Whose call ran ahead in it, if one did. Boxed, as the transaction
    /// lives in futures that grow with it.
    by: Option<Box<Author>>,
    waits: Waits,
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

/// The app, at the version of its digest, whose call ran ahead in a
/// transaction: each shard checks the parts against the app's space and
/// grants, and the version it has installed.
#[derive(Debug)]
struct Author {
    app: AppName,
    digest: Digest,
    /// What the call leaves on its shards besides its writes.
    left: Leaving,
}

impl Author {
    /// `piece`, which the call wrote on `shard`.
    fn sign(&self, piece: Piece, shard: &Shard) -> Piece {
        piece
            .by(self.app.clone(), self.digest)
            .leaving(self.left.within(shard.keys()))
    }
}

/// One shard's part: the shard as its leader held it when the transaction
/// first touched it, its namespace's assurance, and what the transaction
/// read and writes there.
#[derive(Debug)]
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
    /// It holds the part, locked, prepared at this moment.
    Locked(Deadline),
    /// It refused; the part locked nothing.
    Refused,
    /// It refused for this reason: a read changed, another transaction
    /// holds a lock in the way, or the transaction was decided already.
    /// The part locked nothing.
    Aborted(Abort),
    /// No answer: the part may be locked.
    Unknown,
}

impl Prepared {
    /// Whether the shard may hold the part locked, and so is to be told
    /// how the transaction came out.
    const fn may_hold(&self) -> bool {
        match self {
            Self::Locked(_) | Self::Unknown => true,
            Self::Refused | Self::Aborted(_) => false,
        }
    }

    /// Why it refused, if it said.
    fn reason(self) -> Option<Abort> {
        match self {
            Self::Aborted(abort) => Some(abort),
            Self::Locked(_) | Self::Refused | Self::Unknown => None,
        }
    }
}

impl<S: Shards> Across<'_, S> {
    /// Lets the transaction span the two namespaces `mixed` names, of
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

    /// The value of `key` of `namespace`, with the transaction's own
    /// writes applied.
    ///
    /// # Errors
    ///
    /// [`Error::Unmapped`] when the client knows no shards of
    /// `namespace`, [`Error::Unmixed`] when the transaction touched a
    /// namespace of another assurance without leave to mix the two,
    /// [`Error::Unanswered`] when the key's shard has no leader up,
    /// [`Error::Misrouted`] when it does not hold the key, and
    /// [`Error::Refused`] when it cannot read the version.
    pub async fn get_in(
        &mut self,
        namespace: NamespaceId,
        key: &[u8],
    ) -> Result<Option<Vec<u8>>, Error> {
        let shards = self.coordinator.shards;
        let part = self.part(namespace, key).await?;
        if let Some(written) = part.draft.written(key) {
            return Ok(written.map(<[u8]>::to_vec));
        }
        let from = (part.shard.id(), part.draft.read_at());
        let (key, value) = value_at(shards, from, key.to_vec()).await?;
        part.draft.note_read(&key);
        Ok(value)
    }

    /// Sets `key` of `namespace` to `value` when the transaction commits.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn put_in(
        &mut self,
        namespace: NamespaceId,
        key: &[u8],
        value: impl Into<Vec<u8>>,
    ) -> Result<(), Error> {
        self.put_in_for(namespace, key, value, Lifetime::Lasting)
            .await
    }

    /// Sets `key` of `namespace` to `value`, living for `lifetime`, when
    /// the transaction commits.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn put_in_for(
        &mut self,
        namespace: NamespaceId,
        key: &[u8],
        value: impl Into<Vec<u8>>,
        lifetime: Lifetime,
    ) -> Result<(), Error> {
        self.part(namespace, key)
            .await?
            .draft
            .put_for(key, value, lifetime);
        Ok(())
    }

    /// Removes `key` of `namespace` when the transaction commits.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn delete_in(&mut self, namespace: NamespaceId, key: &[u8]) -> Result<(), Error> {
        self.part(namespace, key).await?.draft.delete(key);
        Ok(())
    }

    /// The keys of `span` of `namespace` and their values, in key order,
    /// with the transaction's own writes applied: from each shard the span
    /// crosses. Any write to the span before the transaction commits, even
    /// of a key no one held, aborts it.
    ///
    /// # Errors
    ///
    /// As [`Across::get_in`].
    pub async fn scan_in(
        &mut self,
        namespace: NamespaceId,
        span: &Span,
    ) -> Result<Vec<KeyValue>, Error> {
        let pieces = self.scan_each(namespace, vec![span.clone().into()]).await?;
        Ok(pieces
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .collect())
    }

    /// What each of `windows` of `namespace` finds, with what the transaction wrote over
    /// it, by the pieces of them that lie on a shard each, all asked for at once:
    /// of one with a limit only the piece that comes first in its order, and of
    /// that no more than was read.
    async fn scan_each(
        &mut self,
        namespace: NamespaceId,
        windows: Vec<Window>,
    ) -> Result<Vec<Entries>, Error> {
        let shards = self.coordinator.shards;
        let mut asked = Vec::new();
        for window in windows {
            for (from, piece) in self.pieces(namespace, &window).await? {
                let own = Window::new(piece, window.order(), window.limit());
                asked.push(entries_at(shards, from, own));
            }
        }
        let found = try_join_all(asked).await?;
        let mut found: Vec<_> = found.into_iter().flatten().collect();
        for (piece, entries) in &mut found {
            let (from, to) = bounds(piece);
            let part = self.part(namespace, piece.start()).await?;
            *entries = part.draft.scan(from, to, std::mem::take(entries));
        }
        Ok(found)
    }

    /// The pieces of what `window` asks for that lie on a shard each, with where
    /// to read each: of one with a limit, the first in its order.
    async fn pieces(
        &mut self,
        namespace: NamespaceId,
        window: &Window,
    ) -> Result<Vec<((ShardId, Version), Span)>, Error> {
        let (all, order) = (window.limit() == Limit::NONE, window.order());
        let mut left = Some(window.span().clone());
        if !all && order == Order::Descending {
            // The last piece, as far as the client knows the shards.
            let shards = self.coordinator.shards;
            let known = shards.parts(namespace, window.span()).pop();
            left = known.map(|(piece, _)| piece).or(left);
        }
        let mut pieces = Vec::new();
        while let Some(span) = left {
            let part = self.part(namespace, span.start()).await?;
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

    /// Runs `call` of `namespace` ahead, on the keys the transaction reads,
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
        namespace: NamespaceId,
        call: &oleaph_storage::Call,
        kept: &oleaph_storage::Kept,
    ) -> Result<Result<oleaph_storage::Interpreted, Abort>, Error> {
        self.run_on(Scout::default(), (namespace, call), kept).await
    }

    /// Runs `call` as [`Across::run_in`] does, on what `scout` holds.
    async fn run_on(
        &mut self,
        mut scout: Scout,
        (namespace, call): (NamespaceId, &oleaph_storage::Call),
        kept: &oleaph_storage::Kept,
    ) -> Result<Result<oleaph_storage::Interpreted, Abort>, Error> {
        let now = self.coordinator.shards.now();
        let mut nowhere = |_read: &GraphRead| Err(Abort::Ungraphed);
        for _ in 0..MOST_RUNS {
            let (ran, drawn) = match run_apart(call, now, (&mut scout, &mut nowhere), kept) {
                Ok(Ok(ran)) => ran,
                Ok(Err(abort)) => return Ok(Err(abort)),
                Err(missing) => {
                    self.supply(namespace, (&mut scout, missing)).await?;
                    continue;
                }
            };
            let (reply, writes, asked, stopped) = ran.into_parts();
            if let Some(abort) = stopped {
                return Ok(Err(abort));
            }
            self.write_in(namespace, &writes).await?;
            self.draw_in(namespace, &drawn).await?;
            let left = Leaving::of(call, &reply, asked);
            for home in left.homes() {
                let _part = self.part(namespace, &home).await?;
            }
            if let (Some(app), Some(digest)) = (call.app_name().cloned(), kept.digest()) {
                self.by = Some(Box::new(Author { app, digest, left }));
            }
            return Ok(Ok(reply));
        }
        Err(too_many())
    }

    /// Reads `missing` of `namespace` for a call that runs on `read`.
    async fn supply(
        &mut self,
        namespace: NamespaceId,
        (read, missing): (&mut Scout, Missing),
    ) -> Result<(), Error> {
        match missing {
            Missing::Keys(keys) => {
                for (key, value) in self.get_each(namespace, keys).await? {
                    read.read(key, value);
                }
            }
            Missing::Windows(windows) => {
                for (piece, entries) in self.scan_each(namespace, windows).await? {
                    read.scanned(&piece, entries);
                }
            }
            Missing::Graph(reads) => {
                for (asked, finding) in self.look_each(namespace, reads).await? {
                    read.looked(asked, finding);
                }
            }
            Missing::Listed(roster) => {
                let runs = self.coordinator.shards.partitions(namespace);
                let pages = runs.iter().filter_map(|(run, _)| roster.within(run));
                let unread = pages.filter(|page| !read.has_listed(page)).collect();
                for (page, listed) in self.list_each(namespace, unread).await? {
                    read.listed(page, listed);
                }
            }
        }
        Ok(())
    }

    /// The vertices each of `pages`, all of one shard's partitions, finds of
    /// the graph of `namespace` now, all asked for at once.
    async fn list_each(
        &mut self,
        namespace: NamespaceId,
        pages: Vec<Roster>,
    ) -> Result<Vec<(Roster, Vec<GlobalVertexId>)>, Error> {
        let shards = self.coordinator.shards;
        let mut held = Vec::with_capacity(pages.len());
        for page in pages {
            held.push((
                self.holder(namespace, *page.partitions().start()).await?,
                page,
            ));
        }
        let asked = held.into_iter().map(|(shard, page)| async move {
            let look = AsOf::new(shards.now(), vec![Look::Vertices(page)]);
            let reply = shards.call(shard, Call::AsOf(look)).await;
            let reply = reply.ok_or(Error::Unanswered)?;
            let Reply::AsOf(mut sights) = reply else {
                return Err(Error::of(reply));
            };
            if let Some(Sight::Vertices(listed)) = sights.pop() {
                Ok((page, listed))
            } else {
                Err(Error::Failed("a page of vertices is not one".to_owned()))
            }
        });
        try_join_all(asked).await
    }

    /// What each of `keys` of `namespace` holds, as [`Across::get_in`] finds
    /// it, all asked for at once.
    async fn get_each(
        &mut self,
        namespace: NamespaceId,
        keys: Vec<Vec<u8>>,
    ) -> Result<Vec<Valued>, Error> {
        let shards = self.coordinator.shards;
        let (mut found, mut asked) = (Vec::with_capacity(keys.len()), Vec::new());
        for key in keys {
            let part = self.part(namespace, &key).await?;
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

    /// What each of `reads` finds of the graph of `namespace` now, all asked
    /// for at once.
    async fn look_each(
        &mut self,
        namespace: NamespaceId,
        reads: Vec<GraphRead>,
    ) -> Result<Vec<(GraphRead, Finding)>, Error> {
        let mut held = Vec::with_capacity(reads.len());
        for read in reads {
            held.push((self.holder(namespace, read.vgp()).await?, read));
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

    /// Makes `writes` to `namespace` the transaction's own.
    async fn write_in(&mut self, namespace: NamespaceId, writes: &WriteBatch) -> Result<(), Error> {
        for op in writes.ops() {
            if let KvOp::Put {
                key,
                value,
                lifetime,
            } = op
            {
                self.put_in_for(namespace, key, value.clone(), *lifetime)
                    .await?;
            } else {
                self.delete_in(namespace, op.key()).await?;
            }
        }
        Ok(())
    }

    /// Changes an edge of the graph of `namespace` as `edge` says, a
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
    pub async fn change_edge_in(
        &mut self,
        namespace: NamespaceId,
        edge: EdgeIntent,
    ) -> Result<(), Error> {
        let [leaving, entering] = edge.halves();
        let from = self.holder(namespace, edge.ends().from().vgp()).await?;
        let to = self.holder(namespace, edge.ends().to().vgp()).await?;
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

    /// Removes a vertex of the graph of `namespace` as `removal` says, with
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
        namespace: NamespaceId,
        removal: &Removal,
    ) -> Result<(), Error> {
        self.draw_in(namespace, &EdgeIntents::from(removal.clone()))
            .await
    }

    /// Makes `drawn`, changes to the graph of `namespace` and what was read
    /// there for them, the transaction's own: on each shard, those of the
    /// partitions it holds.
    pub(crate) async fn draw_in(
        &mut self,
        namespace: NamespaceId,
        drawn: &EdgeIntents,
    ) -> Result<(), Error> {
        let reached: BTreeSet<Vgp> = drawn.reached().map(|vgps| *vgps.start()).collect();
        let mut held: BTreeMap<ShardId, BTreeSet<Vgp>> = BTreeMap::new();
        for vgp in reached {
            let shard = self.holder(namespace, vgp).await?;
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
    async fn holder(&mut self, namespace: NamespaceId, vgp: Vgp) -> Result<ShardId, Error> {
        let start = partition_start(vgp)?;
        Ok(self.part(namespace, &start).await?.shard.id())
    }

    /// Commits the transaction in two phases, with this client as its
    /// coordinator. `Committed` carries the version of the commit on the
    /// primary.
    pub async fn commit(self) -> Transacted {
        match self.settle().await {
            Ending::Out(transacted) => transacted,
            Ending::Refused(_) => Transacted::Aborted,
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
        let plan = self.coordinator.plan(shard, primary, ttl);
        self.settle_by(plan).await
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
        let deciding = self.part(primary.namespace(), primary.key()).await?;
        let shard = deciding.shard.id();
        let plan = Plan {
            id: lock.id(),
            deadline: lock.deadline(),
            shard,
            primary,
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

    /// Starts the part of `shard`, which was read at `read_at`, unless the
    /// transaction touched it before.
    pub(crate) fn start(&mut self, shard: Shard, read_at: Version) -> Result<(), Error> {
        let namespace = shard.namespace();
        let assurance = self.coordinator.shards.assurance(namespace);
        let assurance = assurance.ok_or(Error::Unmapped(namespace))?;
        self.admits(namespace, assurance)?;
        let part = self.parts.entry(shard.id());
        let _started = part.or_insert_with(|| Part::new(shard, assurance, read_at));
        Ok(())
    }

    /// Notes that `key` of `namespace` was read, as of when the part of its
    /// shard started: a write to it since fails the commit.
    pub(crate) async fn note_read(
        &mut self,
        namespace: NamespaceId,
        key: &[u8],
    ) -> Result<(), Error> {
        self.part(namespace, key).await?.draft.note_read(key);
        Ok(())
    }

    /// Notes that the keys of `span` in `namespace`, which one shard held,
    /// were read, as [`Across::note_read`] does one: a write of any of them
    /// since, a new one too, fails the commit.
    pub(crate) async fn note_span(
        &mut self,
        namespace: NamespaceId,
        span: &Span,
    ) -> Result<(), Error> {
        let part = self.part(namespace, span.start()).await?;
        let (start, end) = bounds(span);
        if !part.shard.keys().holds(start, end) {
            return Err(Error::Misrouted(Box::new(part.shard.clone())));
        }
        part.draft.note_range(start, end);
        Ok(())
    }

    /// The part of the shard that holds `key` of `namespace`, started
    /// when the transaction first touches the shard.
    async fn part(&mut self, namespace: NamespaceId, key: &[u8]) -> Result<&mut Part, Error> {
        let shards = self.coordinator.shards;
        let unmapped = || Error::Unmapped(namespace);
        let assurance = shards.assurance(namespace).ok_or_else(unmapped)?;
        let shard = shards.locate(namespace, key).ok_or_else(unmapped)?;
        self.admits(namespace, assurance)?;
        let part = match self.parts.entry(shard) {
            Entry::Occupied(part) => part.into_mut(),
            Entry::Vacant(vacant) => {
                if self.waits == Waits::ForAll {
                    caught_up_on(shards, shard, |_| true).await;
                }
                let (held, read_at) = match shards.call(shard, Call::Begin).await {
                    Some(Reply::Begun { shard, at }) => (shard, at),
                    Some(other) => return Err(Error::of(other)),
                    None => return Err(Error::Unanswered),
                };
                vacant.insert(Part::new(held, assurance, read_at))
            }
        };
        if part.shard.namespace() != namespace || !part.shard.keys().contains(key) {
            return Err(Error::Misrouted(Box::new(part.shard.clone())));
        }
        Ok(part)
    }

    /// Whether the transaction may touch `namespace`, kept as `assurance`
    /// says: each namespace it touched of another assurance must have
    /// leave to mix with it.
    fn admits(&self, namespace: NamespaceId, assurance: Assurance) -> Result<(), Error> {
        let unmixed = self.parts.values().find_map(|part| {
            let mix = Mix::new(part.shard.namespace(), namespace)?;
            let mixes = part.assurance != assurance;
            (mixes && !self.mixes.contains(&mix)).then_some(mix)
        });
        unmixed.map_or(Ok(()), |mix| Err(Error::Unmixed(mix)))
    }
}

/// A part as it goes to its shard.
type Placed = (ShardId, Piece);

/// The command that prepares a part, as it goes to its shard.
type Outgoing = (ShardId, Command);

/// Where the keys of the slot of `vgp` begin, which tells its shard.
pub(crate) fn partition_start(vgp: Vgp) -> Result<[u8; 3], Error> {
    KeySlot::new(vgp.get())
        .map(KeySlot::start)
        .ok_or_else(|| Error::Failed("a partition beyond the slots".to_owned()))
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
            let piece = part.draft.into_part(part.shard.namespace());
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
/// say: to commit past the moment of every part, when each is locked
/// (see `specs/snapshot/snapshot.qnt`), or else to abort.
fn proposed<'answers>(answers: impl IntoIterator<Item = &'answers Prepared>) -> Decision {
    answers
        .into_iter()
        .try_fold(Deadline::new(0), |past, prepared| match prepared {
            Prepared::Locked(at) => Some(past.max(at.next())),
            Prepared::Refused | Prepared::Aborted(_) | Prepared::Unknown => None,
        })
        .map_or(Decision::Abort, Decision::Commit)
}

/// How a shard answered a prepare with `reply`.
fn prepared(reply: Option<Reply>) -> Prepared {
    match reply {
        Some(Reply::Applied(Outcome::Decided(at) | Outcome::Prepared(at))) => {
            Prepared::Locked(at.moment())
        }
        Some(Reply::Applied(Outcome::Aborted(abort))) => Prepared::Aborted(abort),
        Some(Reply::Misrouted(_)) => Prepared::Refused,
        _ => Prepared::Unknown,
    }
}

/// The primary of a transaction with `parts`: the shard and the first key
/// it writes, or, when it writes nothing, the start of the first shard it
/// read. When it mixes namespaces of both assurances, it is decided on
/// the crash fault tolerant side, so only those parts are looked at: a
/// crash fault tolerant shard proves nothing, so a Byzantine fault
/// tolerant primary could never be shown its parts prepared, while a
/// Byzantine fault tolerant shard takes the coordinator's word for a
/// primary in a namespace it is let mix with. `None` when it touched no
/// shard.
fn primary(parts: &BTreeMap<ShardId, Part>) -> Option<(ShardId, Primary)> {
    let is_trusted = |part: &Part| part.assurance == Assurance::Cft;
    if parts.values().any(is_trusted) {
        first(parts.iter().filter(|(_, part)| is_trusted(part)))
    } else {
        first(parts.iter())
    }
}

/// The first key that `parts` write, with its shard, or, when they write
/// nothing, the start of the first of them.
fn first<'parts>(
    parts: impl Iterator<Item = (&'parts ShardId, &'parts Part)> + Clone,
) -> Option<(ShardId, Primary)> {
    let at =
        |id: &ShardId, part: &Part, key: &[u8]| (*id, Primary::new(part.shard.namespace(), key));
    let mut written = parts.clone().filter_map(|(id, part)| {
        let key = part.draft.first_write()?;
        Some(at(id, part, key))
    });
    written.next().or_else(|| {
        let (id, part) = { parts }.next()?;
        Some(at(id, part, part.shard.start()))
    })
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use oleaph_meta::{Assurance, Mix};
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId};
    use oleaph_storage::{
        Abort, AppName, Command, Deadline, Decide, Decision, Digest, End, KvOp, Lifetime, Outcome,
        Primary, Span, Stamp, TxnId, Version,
    };
    use parking_lot::Mutex;

    use super::{Coordinator, Mixed, Transacted};

    /// When every transaction here commits.
    const COMMITTED: Stamp = Stamp::new(Version::new(3), Deadline::new(90));

    /// When shard `id` prepares its part of any transaction.
    fn prepared_on(id: ShardId) -> Stamp {
        Stamp::new(Version::new(2), Deadline::new(id.get().saturating_mul(10)))
    }
    use crate::remote::{Call, Progress, Reply};
    use crate::shards::{Error, Shards};

    /// Keys before `m` on the first shard, the rest on shard 2.
    fn held(id: ShardId) -> Shard {
        let span = if id == ShardId::FIRST {
            Span::new("", End::Before(b"m".to_vec()))
        } else {
            Span::new("m", End::Unbounded)
        };
        Shard::new(NamespaceId::DEFAULT, id, span.unwrap(), Epoch::new(1))
    }

    /// Two shards that begin at version 1 and decide as told; `refusing`
    /// answers every prepare with its reply instead.
    struct Two {
        refusing: Option<(ShardId, Reply)>,
        /// How the default namespace is kept.
        assurance: Assurance,
        /// The deadline each prepare carried.
        deadlines: Mutex<Vec<Deadline>>,
        decided: Mutex<Vec<(ShardId, Decision)>>,
        /// The writes each prepare carried.
        prepared: Mutex<Vec<(ShardId, Vec<KvOp>)>>,
        /// The app whose call wrote each part prepared, if one did.
        writers: Mutex<Vec<Option<(AppName, Digest)>>>,
        /// The proofs asked for.
        proved: Mutex<Vec<(ShardId, Progress)>>,
    }

    impl Two {
        fn new(refusing: Option<(ShardId, Reply)>) -> Self {
            Self {
                refusing,
                assurance: Assurance::Cft,
                deadlines: Mutex::new(Vec::new()),
                decided: Mutex::new(Vec::new()),
                prepared: Mutex::new(Vec::new()),
                writers: Mutex::new(Vec::new()),
                proved: Mutex::new(Vec::new()),
            }
        }

        /// How shard `id` takes `decide`.
        fn decide(&self, id: ShardId, decide: &Decide) -> Reply {
            self.decided.lock().push((id, decide.decision()));
            Reply::Applied(match decide.decision() {
                Decision::Commit(_) | Decision::Committed(_) => Outcome::Decided(COMMITTED),
                Decision::Abort | _ => Outcome::Aborted(Abort::RolledBack(decide.id())),
            })
        }

        /// How shard `id` takes `command`, a decision with proofs.
        fn grounded(&self, id: ShardId, command: &Command) -> Option<Reply> {
            if let Command::Decide(decide) = command {
                Some(self.decide(id, decide))
            } else {
                None
            }
        }

        fn refused(&self, id: ShardId) -> Option<Reply> {
            let (shard, reply) = self.refusing.as_ref()?;
            (*shard == id).then(|| reply.clone())
        }
    }

    impl Shards for Two {
        fn locate(&self, namespace: NamespaceId, key: &[u8]) -> Option<ShardId> {
            if namespace != NamespaceId::DEFAULT {
                return None;
            }
            Some(if key < b"m".as_slice() {
                ShardId::FIRST
            } else {
                ShardId::new(2)
            })
        }

        fn assurance(&self, namespace: NamespaceId) -> Option<Assurance> {
            (namespace == NamespaceId::DEFAULT).then_some(self.assurance)
        }

        async fn refresh(&self) -> Vec<Shard> {
            vec![held(ShardId::FIRST), held(ShardId::new(2))]
        }

        async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
            let id = shard;
            Some(match call {
                Call::Begin => Reply::Begun {
                    shard: held(id),
                    at: Version::new(1),
                },
                Call::Propose(Command::Prepare(_)) if self.refused(id).is_some() => {
                    self.refused(id)?
                }
                Call::Propose(Command::Prepare(prepare)) => {
                    self.deadlines.lock().push(prepare.deadline());
                    let writes = prepare.transaction().writes().ops().to_vec();
                    self.prepared.lock().push((id, writes));
                    let by = prepare.part().writer();
                    self.writers
                        .lock()
                        .push(by.map(|by| (by.app().clone(), by.digest())));
                    Reply::Applied(Outcome::Prepared(prepared_on(id)))
                }
                Call::Get { at, .. } if at == Version::new(1) => {
                    Reply::Value(Some(b"old".to_vec()))
                }
                Call::Txn(_, progress) => {
                    self.proved.lock().push((id, progress));
                    Reply::Certified(vec![1])
                }
                Call::Grounded(command, _) => self.grounded(id, &command)?,
                Call::Propose(Command::Decide(decide)) => self.decide(id, &decide),
                other @ (Call::Get { .. }
                | Call::Latest(_)
                | Call::LatestRange(_)
                | Call::LatestRanking(_)
                | Call::LatestIndexing(_)
                | Call::LatestSlice(..)
                | Call::LatestGraph(_)
                | Call::AsOf(_)
                | Call::Moving(_)
                | Call::Fate(_)
                | Call::Locked(_)
                | Call::Search(_)
                | Call::Route(_)
                | Call::Procedures
                | Call::Query(_)
                | Call::Face(_)
                | Call::Readiness(_)
                | Call::Run(_)
                | Call::Rehearse(_)
                | Call::Hold(_)
                | Call::Chunk(_)
                | Call::Await { .. }
                | Call::Scan { .. }
                | Call::Propose(_)
                | Call::Submit(_)
                | Call::Deliver(..)
                | Call::Status { .. }
                | Call::Watch { .. }
                | Call::Certified(_)
                | Call::Successions(_)
                | Call::Reshaped
                | Call::Listed(_)
                | Call::Parcel { .. }
                | Call::Digests(_)
                | Call::Accept { .. }
                | Call::Witness { .. }) => Reply::Failed(format!("{other:?}")),
            })
        }

        fn now(&self) -> Deadline {
            Deadline::new(0)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    fn put_a_and_z(shards: &Two) -> Transacted {
        async {
            let mut txn = Coordinator::new(shards).begin(NamespaceId::DEFAULT);
            txn.put(b"a", "1").await.unwrap();
            txn.put(b"z", "1").await.unwrap();
            txn.commit().await
        }
        .now_or_never()
        .unwrap()
    }

    #[test]
    fn reads_see_the_shard_and_then_the_writes() {
        let shards = Two::new(None);
        let committed = async {
            let mut txn = Coordinator::new(&shards).begin(NamespaceId::DEFAULT);
            let old = Some(b"old".to_vec());
            assert_eq!(txn.get(b"a").await.unwrap(), old, "the shard");
            txn.put(b"a", "1").await.unwrap();
            assert_eq!(txn.get(b"a").await.unwrap(), Some(b"1".to_vec()), "own");
            txn.delete(b"z").await.unwrap();
            assert_eq!(txn.get(b"z").await.unwrap(), None, "own delete");
            txn.commit().await
        }
        .now_or_never()
        .unwrap();
        assert_eq!(committed, Transacted::Committed(Version::new(3)));
        let prepared = shards.prepared.lock().clone();
        let put = KvOp::Put {
            key: b"a".to_vec(),
            value: b"1".to_vec(),
            lifetime: Lifetime::Lasting,
        };
        let delete = KvOp::Delete { key: b"z".to_vec() };
        let expected = [(ShardId::FIRST, vec![put]), (ShardId::new(2), vec![delete])];
        assert_eq!(prepared, expected, "each shard's writes");
    }

    #[test]
    fn a_call_of_an_app_run_ahead_names_the_app_in_every_part() {
        let shards = Two::new(None);
        let shop = crate::fixture::shop();
        let digest = Digest::component(b"shop 1");
        let call =
            crate::fixture::call("put", &["app/shop/a", "z"]).with_shared(vec![b"z".to_vec()]);
        let kept = oleaph_storage::Kept::installed(
            Some(std::sync::Arc::from(b"shop 1".as_slice())),
            oleaph_storage::Fuel::DEFAULT,
            digest,
        );
        let committed = async {
            let mut txn = Coordinator::new(&shards).begin(NamespaceId::DEFAULT);
            let reply = txn
                .run_in(NamespaceId::DEFAULT, &call, &kept)
                .await
                .unwrap();
            assert_eq!(
                reply,
                Ok(oleaph_storage::Interpreted::Replied(b"ok".to_vec()))
            );
            txn.commit().await
        }
        .now_or_never()
        .unwrap();
        assert_eq!(committed, Transacted::Committed(Version::new(3)));
        let by = Some((shop, digest));
        assert_eq!(*shards.writers.lock(), [by.clone(), by], "both parts");
        assert_eq!(
            put_a_and_z(&Two::new(None)),
            Transacted::Committed(Version::new(3))
        );
        let plain = Two::new(None);
        let _committed = put_a_and_z(&plain);
        assert_eq!(*plain.writers.lock(), [None, None], "no app's");
    }

    #[test]
    fn a_coordinator_gives_a_committee_longer_to_decide() {
        for (assurance, ttl) in [
            (Assurance::Cft, super::LOCK_TTL),
            (Assurance::Bft, super::BFT_LOCK_TTL),
        ] {
            let shards = Two {
                assurance,
                ..Two::new(None)
            };
            assert_eq!(put_a_and_z(&shards), Transacted::Committed(Version::new(3)));
            let millis = u64::try_from(ttl.as_millis()).unwrap();
            let deadline = Deadline::new(millis);
            let deadlines = shards.deadlines.lock().clone();
            assert_eq!(deadlines, [deadline, deadline], "{assurance:?}");
        }
    }

    #[test]
    fn every_shard_hears_a_commit() {
        let shards = Two::new(None);
        assert_eq!(put_a_and_z(&shards), Transacted::Committed(Version::new(3)));
        let decided = shards.decided.lock().clone();
        let past = prepared_on(ShardId::new(2)).moment().next();
        assert_eq!(
            decided,
            [
                (ShardId::FIRST, Decision::Commit(past)),
                (ShardId::new(2), Decision::Committed(COMMITTED.moment())),
            ],
            "past the last part, then as the primary committed"
        );
    }

    #[test]
    fn a_committee_is_shown_what_a_decision_stands_on() {
        let second = ShardId::new(2);
        let bft = |refusing| Two {
            assurance: Assurance::Bft,
            ..Two::new(refusing)
        };
        let shards = bft(None);
        assert_eq!(put_a_and_z(&shards), Transacted::Committed(Version::new(3)));
        assert_eq!(
            *shards.proved.lock(),
            [
                (second, Progress::Prepared),
                (ShardId::FIRST, Progress::Decided),
            ],
            "the part to the primary, then the decision to the part"
        );
        let refused = bft(Some((ShardId::FIRST, Reply::Misrouted(held(second)))));
        assert_eq!(put_a_and_z(&refused), Transacted::Aborted);
        assert_eq!(
            *refused.proved.lock(),
            [(ShardId::FIRST, Progress::Decided)],
            "the primary aborts on nothing"
        );
        let crash = Two::new(None);
        let _committed = put_a_and_z(&crash);
        assert!(crash.proved.lock().is_empty(), "taken on word");
    }

    #[test]
    fn a_shard_that_refused_to_prepare_is_not_told() {
        let second = ShardId::new(2);
        let conflict = Abort::Conflict {
            key: b"z".to_vec(),
            version: Version::new(2),
        };
        for refusal in [
            Reply::Misrouted(held(second)),
            Reply::Applied(Outcome::Aborted(conflict)),
        ] {
            let shards = Two::new(Some((second, refusal.clone())));
            assert_eq!(put_a_and_z(&shards), Transacted::Aborted, "{refusal:?}");
            let decided = shards.decided.lock().clone();
            let primary = [(ShardId::FIRST, Decision::Abort)];
            assert_eq!(decided, primary, "only the primary: {refusal:?}");
        }
    }

    #[test]
    fn a_part_prepared_beside_a_refused_one_is_told_to_abort() {
        let refusal = Reply::Misrouted(held(ShardId::FIRST));
        let shards = Two::new(Some((ShardId::FIRST, refusal)));
        assert_eq!(put_a_and_z(&shards), Transacted::Aborted);
        let decided = shards.decided.lock().clone();
        assert_eq!(
            decided,
            [
                (ShardId::FIRST, Decision::Abort),
                (ShardId::new(2), Decision::Abort),
            ],
            "every part goes out at once, and the one locked is released"
        );
    }

    #[test]
    fn a_namespace_without_shards_is_refused() {
        let shards = Two::new(None);
        let other = NamespaceId::new(3);
        let refused = async {
            let mut txn = Coordinator::new(&shards).begin(other);
            txn.put(b"a", "1").await
        }
        .now_or_never()
        .unwrap();
        assert_eq!(refused, Err(Error::Unmapped(other)), "unmapped");
    }

    /// One shard, which answers a whole transaction and a decision on it as
    /// told, and keeps what it was asked to commit.
    struct Lone {
        whole: Reply,
        decided: Option<Reply>,
        asked: Mutex<Vec<Command>>,
    }

    impl Shards for Lone {
        fn locate(&self, _namespace: NamespaceId, _key: &[u8]) -> Option<ShardId> {
            Some(ShardId::FIRST)
        }

        fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
            Some(Assurance::Cft)
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
            let Call::Propose(command) = call else {
                return Some(Reply::Begun {
                    shard: held(shard),
                    at: Version::new(1),
                });
            };
            let is_whole = matches!(command, Command::Whole(_));
            self.asked.lock().push(command);
            if is_whole {
                Some(self.whole.clone())
            } else {
                self.decided.clone()
            }
        }

        fn now(&self) -> Deadline {
            Deadline::new(0)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    #[test]
    fn a_transaction_on_one_shard_commits_in_one_command() {
        let done = |outcome| Reply::Applied(outcome);
        let rolled_back = || done(Outcome::Aborted(Abort::RolledBack(TxnId::new(1))));
        let conflict = Abort::Conflict {
            key: b"a".to_vec(),
            version: Version::new(2),
        };
        let shut = Abort::Held {
            by: TxnId::new(7),
            primary: Primary::new(NamespaceId::DEFAULT, "a"),
            deadline: Deadline::new(5),
        };
        let lost = || Reply::Failed("lost".into());
        let committed = Some(Transacted::Committed(Version::new(3)));
        // What the shard says, and what it says when asked to abort: how it
        // came out, why, and whether it had to be asked.
        for (whole, decided, out, why, asks) in [
            (
                done(Outcome::Decided(COMMITTED)),
                None,
                committed,
                None,
                false,
            ),
            (
                done(Outcome::Aborted(conflict.clone())),
                None,
                None,
                Some(conflict),
                false,
            ),
            (
                lost(),
                Some(done(Outcome::Decided(COMMITTED))),
                committed,
                None,
                true,
            ),
            (
                lost(),
                Some(rolled_back()),
                Some(Transacted::Aborted),
                None,
                true,
            ),
            (lost(), None, Some(Transacted::Unknown), None, true),
            (
                done(Outcome::Aborted(shut.clone())),
                Some(rolled_back()),
                None,
                Some(shut.clone()),
                true,
            ),
            (
                done(Outcome::Aborted(shut)),
                None,
                Some(Transacted::Unknown),
                None,
                true,
            ),
        ] {
            let shards = Lone {
                whole,
                decided,
                asked: Mutex::new(Vec::new()),
            };
            let ending = async {
                let mut txn = Coordinator::new(&shards).begin(NamespaceId::DEFAULT);
                txn.put(b"a", "1").await.unwrap();
                txn.settle().await
            };
            let (came_out, refusal) = match ending.now_or_never().unwrap() {
                super::Ending::Out(transacted) => (Some(transacted), None),
                super::Ending::Refused(abort) => (None, Some(abort)),
            };
            let asked = shards.asked.into_inner();
            assert_eq!((came_out, refusal), (out, why), "{asked:?}");
            // A lock in the way past its deadline is resolved as well.
            let aborts = asked.iter().filter(|command| {
                matches!(command, Command::Decide(decide) if decide.id() == TxnId::new(1))
            });
            assert_eq!(aborts.count(), usize::from(asks), "{asked:?}");
        }
    }

    #[test]
    fn a_shard_of_another_namespace_is_misrouted() {
        let shards = Elsewhere;
        let misrouted = async {
            let mut txn = Coordinator::new(&shards).begin(NamespaceId::DEFAULT);
            txn.put(b"a", "1").await
        }
        .now_or_never()
        .unwrap();
        let held = Shard::whole(NamespaceId::new(5), ShardId::FIRST);
        assert_eq!(
            misrouted,
            Err(Error::Misrouted(Box::new(held))),
            "another namespace"
        );
    }

    /// A shard that answers a begin as a shard of another namespace.
    struct Elsewhere;

    impl Shards for Elsewhere {
        fn locate(&self, _namespace: NamespaceId, _key: &[u8]) -> Option<ShardId> {
            Some(ShardId::FIRST)
        }

        fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
            Some(Assurance::Cft)
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
            Some(Reply::Begun {
                shard: Shard::whole(NamespaceId::new(5), ShardId::FIRST),
                at: Version::new(1),
            })
        }

        fn now(&self) -> Deadline {
            Deadline::new(0)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    #[test]
    fn a_shard_that_did_not_answer_is_told() {
        let second = ShardId::new(2);
        let shards = Two::new(Some((second, Reply::Failed("lost".into()))));
        assert_eq!(put_a_and_z(&shards), Transacted::Aborted);
        let decided = shards.decided.lock().clone();
        let abort = Decision::Abort;
        assert_eq!(decided, [(ShardId::FIRST, abort), (second, abort)], "both");
    }

    /// The default namespace and `ns1`, crash fault tolerant, and `ns2`,
    /// Byzantine fault tolerant, each one shard: shards 1, 3 and 4. It
    /// records where each decision was told, and the primary it named.
    #[derive(Default)]
    struct Spaces {
        decided: Mutex<Vec<(ShardId, Decision, Primary)>>,
    }

    const CFT: NamespaceId = NamespaceId::new(1);
    const BFT: NamespaceId = NamespaceId::new(2);

    fn shard_of(namespace: NamespaceId) -> Option<Shard> {
        let id = match namespace.get() {
            0 => ShardId::FIRST,
            1 => ShardId::new(3),
            2 => ShardId::new(4),
            _ => return None,
        };
        Some(Shard::whole(namespace, id))
    }

    impl Shards for Spaces {
        fn locate(&self, namespace: NamespaceId, _key: &[u8]) -> Option<ShardId> {
            Some(shard_of(namespace)?.id())
        }

        fn assurance(&self, namespace: NamespaceId) -> Option<Assurance> {
            let _known: Shard = shard_of(namespace)?;
            Some(if namespace == BFT {
                Assurance::Bft
            } else {
                Assurance::Cft
            })
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
            let namespace = NamespaceId::new(match shard.get() {
                1 => 0,
                3 => 1,
                _ => 2,
            });
            Some(match call {
                Call::Begin => Reply::Begun {
                    shard: shard_of(namespace)?,
                    at: Version::new(1),
                },
                Call::Get { .. } => Reply::Value(None),
                Call::Latest(keys) => Reply::Values(Version::ZERO, vec![None; keys.len()]),
                Call::Propose(Command::Prepare(_)) => {
                    Reply::Applied(Outcome::Prepared(prepared_on(shard)))
                }
                Call::Propose(Command::Decide(decide)) => {
                    let told = (shard, decide.decision(), decide.primary().clone());
                    self.decided.lock().push(told);
                    Reply::Applied(Outcome::Decided(COMMITTED))
                }
                other @ (Call::Scan { .. }
                | Call::LatestRange(_)
                | Call::LatestRanking(_)
                | Call::LatestIndexing(_)
                | Call::LatestSlice(..)
                | Call::LatestGraph(_)
                | Call::AsOf(_)
                | Call::Moving(_)
                | Call::Fate(_)
                | Call::Locked(_)
                | Call::Search(_)
                | Call::Route(_)
                | Call::Procedures
                | Call::Query(_)
                | Call::Face(_)
                | Call::Readiness(_)
                | Call::Run(_)
                | Call::Rehearse(_)
                | Call::Hold(_)
                | Call::Chunk(_)
                | Call::Await { .. }
                | Call::Propose(_)
                | Call::Txn(..)
                | Call::Deliver(..)
                | Call::Grounded(..)
                | Call::Submit(_)
                | Call::Status { .. }
                | Call::Watch { .. }
                | Call::Certified(_)
                | Call::Successions(_)
                | Call::Reshaped
                | Call::Listed(_)
                | Call::Parcel { .. }
                | Call::Digests(_)
                | Call::Accept { .. }
                | Call::Witness { .. }) => Reply::Failed(format!("{other:?}")),
            })
        }

        fn now(&self) -> Deadline {
            Deadline::new(0)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    /// Where `shards` were told the decision on a transaction, in turn.
    fn told(shards: &Spaces) -> Vec<ShardId> {
        shards.decided.lock().iter().map(|(id, _, _)| *id).collect()
    }

    /// The primary the first decision named.
    fn primary_of(shards: &Spaces) -> Primary {
        shards.decided.lock().first().unwrap().2.clone()
    }

    #[test]
    fn namespaces_alike_mix_freely() {
        let shards = Spaces::default();
        let committed = async {
            let mut txn = Coordinator::new(&shards).begin(NamespaceId::DEFAULT);
            txn.put(b"a", "1").await.unwrap();
            txn.put_in(CFT, b"b", "2").await.unwrap();
            txn.commit().await
        }
        .now_or_never()
        .unwrap();
        assert_eq!(committed, Transacted::Committed(Version::new(3)), "commits");
        assert_eq!(told(&shards), [ShardId::FIRST, ShardId::new(3)], "both");
        let primary = Primary::new(NamespaceId::DEFAULT, "a");
        assert_eq!(primary_of(&shards), primary, "the first write");
    }

    #[test]
    fn assurances_mix_only_with_leave() {
        let shards = Spaces::default();
        let refused = async {
            let mut txn = Coordinator::new(&shards).begin(NamespaceId::DEFAULT);
            txn.put(b"a", "1").await.unwrap();
            txn.put_in(BFT, b"b", "2").await
        }
        .now_or_never()
        .unwrap();
        let mix = Mix::new(NamespaceId::DEFAULT, BFT).unwrap();
        assert_eq!(refused, Err(Error::Unmixed(mix)), "no leave");
        let from_bft = async {
            let mut txn = Coordinator::new(&shards).begin(BFT);
            let _value = txn.get(b"b").await.unwrap();
            txn.delete_in(CFT, b"c").await
        }
        .now_or_never()
        .unwrap();
        let other = Mix::new(CFT, BFT).unwrap();
        assert_eq!(from_bft, Err(Error::Unmixed(other)), "either way");
        let wrong = async {
            let mut txn = Coordinator::new(&shards).begin(NamespaceId::DEFAULT);
            txn.admit(Mixed::given(other));
            txn.put(b"a", "1").await.unwrap();
            txn.put_in(BFT, b"b", "2").await
        }
        .now_or_never()
        .unwrap();
        assert_eq!(wrong, Err(Error::Unmixed(mix)), "leave for another pair");
        assert!(shards.decided.lock().is_empty(), "nothing told");
    }

    #[test]
    fn a_mixed_transaction_is_decided_on_the_cft_side() {
        let shards = Spaces::default();
        let mixed = Mixed::given(Mix::new(NamespaceId::DEFAULT, BFT).unwrap());
        let committed = async {
            let mut txn = Coordinator::new(&shards).begin(NamespaceId::DEFAULT);
            txn.admit(mixed);
            txn.put_in(BFT, b"b", "2").await.unwrap();
            txn.put(b"a", "1").await.unwrap();
            txn.commit().await
        }
        .now_or_never()
        .unwrap();
        assert_eq!(committed, Transacted::Committed(Version::new(3)), "commits");
        assert_eq!(
            told(&shards),
            [ShardId::FIRST, ShardId::new(4)],
            "cft first"
        );
        assert_eq!(
            primary_of(&shards),
            Primary::new(NamespaceId::DEFAULT, "a"),
            "its write"
        );

        let read = Spaces::default();
        let reading = async {
            let mut txn = Coordinator::new(&read).begin(NamespaceId::DEFAULT);
            txn.admit(mixed);
            let _value = txn.get(b"a").await.unwrap();
            txn.put_in(BFT, b"b", "2").await.unwrap();
            txn.commit().await
        }
        .now_or_never()
        .unwrap();
        assert_eq!(reading, Transacted::Committed(Version::new(3)), "commits");
        assert_eq!(told(&read), [ShardId::FIRST, ShardId::new(4)], "cft first");
        assert_eq!(
            primary_of(&read),
            Primary::new(NamespaceId::DEFAULT, ""),
            "where it read"
        );
    }
}
