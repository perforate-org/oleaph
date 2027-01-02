//! Writes a client signs itself, for a Byzantine fault tolerant shard: a
//! replica cannot change them, nor write in the client's name.
//!
//! The client makes the ingress, signs it, and hands it to the committee.
//! It knows the ingress's id, so it asks the committee what became of that
//! ingress and believes what enough members say alike, as it does a read.

pub use self::introduction::Introduction;

pub(crate) mod apps;
pub(crate) mod easing;
mod hearing;
mod introduction;
mod publishing;
mod seclusion;

use std::collections::BTreeSet;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use oleaph_bft::dag::{Host, Replica, Weight};
use oleaph_bft::{
    Addressee, Certified, Claim, DRIFT, Disallowed, Epoch, Grounds, ImportStep, Ingress, IngressId,
    LIFETIME, Nonce, Onward, Order, Settled, SignedBatch, SignedIngress, Time, Undone,
};
use oleaph_consensus::{Error, Replicated as _};
use oleaph_crypto::{Chain, Principal, Signature, SigningKey};
use oleaph_shard::Shard;
use oleaph_storage::{
    Abort, AppName, Barred, Command, Deadline, KvStateOn, MessageId, Outcome, Prefix, Span,
    Unreadable, Unsettled, Version, Window,
};

use self::apps::{there, told_of};
use self::seclusion::Tells;
use crate::proved;
use crate::remote::{Call, Hearing, Reply, Sought, Status, answer, put_count};
use crate::terms::{claim, status, told};

/// How long a client waits before it asks again what became of a write.
pub(crate) const STATUS_PAUSE: Duration = Duration::from_millis(250);

/// How long a member keeps a client that watches for what became of a
/// write waiting, at most: shorter than the client waits for an answer.
pub(crate) const WATCH: Duration = Duration::from_millis(750);

/// How long a member lets the version a query reads come, at most: another
/// member told the client of it, and this one applies it soon after, unless
/// it is behind.
const SOON: Duration = Duration::from_millis(250);

/// How many times a client asks what became of a write before it gives
/// up: until the write's ingress expired on every member's clock, when an
/// honest member can only say it applied or expired.
pub(crate) const STATUS_POLLS: u128 = match LIFETIME
    .saturating_add(DRIFT)
    .as_millis()
    .checked_div(STATUS_PAUSE.as_millis())
{
    Some(polls) => polls,
    None => 0,
};

/// `now` on the shared clock, as a Byzantine fault tolerant shard's
/// clocks tell it.
pub(crate) const fn moment(now: Deadline) -> Time {
    Time::at(now)
}

/// Who a client writes as: a key that speaks for its sender, directly or
/// through a chain of delegations, as Internet Identity's are.
#[derive(Debug, Clone)]
pub struct Signer {
    chain: Chain,
    /// The principal `chain` authenticates, found once: finding it hashes
    /// the root key, which every ingress would otherwise repeat.
    sender: Principal,
    session: SigningKey,
    nonces: Nonces,
}

/// Where a signer's nonces come from.
#[derive(Debug, Clone)]
enum Nonces {
    /// [`Nonce::fresh`]: unlike any other process's.
    Fresh,
    /// `origin`, then how many came before: the same in every run.
    Counted { origin: u64, count: Arc<AtomicU64> },
}

impl Nonces {
    fn next(&self) -> Nonce {
        match self {
            Self::Fresh => Nonce::fresh(),
            Self::Counted { origin, count } => {
                let mut bytes = [0; 16];
                let (high, low) = bytes.split_at_mut(8);
                high.copy_from_slice(&origin.to_le_bytes());
                low.copy_from_slice(&count.fetch_add(1, Ordering::Relaxed).to_le_bytes());
                Nonce::new(bytes)
            }
        }
    }
}

impl Signer {
    /// Writes as `key`'s own principal.
    #[must_use]
    pub fn key(key: SigningKey) -> Self {
        Self::delegated(Chain::direct(key.verifying_key()), key)
    }

    /// Writes as the principal `chain`'s root authenticates, signing with
    /// `session`, the key its last delegation lets speak.
    #[must_use]
    pub fn delegated(chain: Chain, session: SigningKey) -> Self {
        Self {
            sender: chain.sender(),
            chain,
            session,
            nonces: Nonces::Fresh,
        }
    }

    /// Its chain, and the signature of the session, the chain's last key, of
    /// `statement`.
    fn states(&self, statement: &[u8]) -> (Chain, Signature) {
        (self.chain.clone(), self.session.sign(statement))
    }

    /// Who it writes as.
    #[must_use]
    pub const fn sender(&self) -> Principal {
        self.sender
    }

    /// Numbers its ingress from `origin` on, instead of at random, and signs
    /// it alike in every run, as a deterministic simulation needs. No other
    /// signer for the same sender may count from the same origin, or a
    /// write of one would stand for the other's.
    #[must_use]
    pub fn counting(self, origin: u64) -> Self {
        Self {
            nonces: Nonces::Counted {
                origin,
                count: Arc::new(AtomicU64::new(0)),
            },
            session: self.session.repeatable(),
            ..self
        }
    }

    /// `command`, as an ingress for `whom` that expires a lifetime after
    /// `now`, signed, with `grounds` if any: the call that hands it to a
    /// member, and the call that asks what became of it.
    pub(crate) fn sign(
        &self,
        whom: &Addressee,
        command: Command,
        now: Deadline,
        grounds: Option<&Grounds>,
    ) -> Option<[Call; 2]> {
        let bytes = command.encode().ok()?.payload().to_vec();
        if let Some(grounds) = grounds {
            return self.sign_grounded(whom, bytes, now, grounds);
        }
        let (signed, status) = self.ingress(whom, bytes, now);
        Some([Call::Submit(Order::Command(signed).encode()), status])
    }

    /// `command`, the bytes of a command that a shard's own rules read, on
    /// `grounds`, as [`Signer::sign`] signs one.
    pub(crate) fn sign_grounded(
        &self,
        whom: &Addressee,
        command: Vec<u8>,
        now: Deadline,
        grounds: &Grounds,
    ) -> Option<[Call; 2]> {
        let (signed, status) = self.ingress(whom, command, now);
        let order = grounds.order(signed).ok()?;
        Some([Call::Submit(order.encode()), status])
    }

    /// `commands`, each the bytes of a command, as ingresses for `whom`
    /// that expire a lifetime after `now`, signed together: the call that
    /// hands them to a member, and for each the call that asks what became
    /// of it. One goes alone, as [`Signer::sign`] signs it; `None` when
    /// there are none or more than a [`SignedBatch`] holds.
    pub(crate) fn sign_batch(
        &self,
        whom: &Addressee,
        commands: Vec<Vec<u8>>,
        now: Deadline,
    ) -> Option<(Call, Vec<Call>)> {
        let (ingresses, statuses): (Vec<Ingress>, Vec<Call>) = commands
            .into_iter()
            .map(|command| self.unsigned(command, now))
            .unzip();
        let order = match <[Ingress; 1]>::try_from(ingresses) {
            Ok([ingress]) => Order::Command(SignedIngress::delegated(
                self.chain.clone(),
                &self.session,
                whom,
                ingress,
            )),
            Err(ingresses) => Order::Batch(SignedBatch::delegated(
                self.chain.clone(),
                &self.session,
                whom,
                ingresses,
            )?),
        };
        Some((Call::Submit(order.encode()), statuses))
    }

    /// `step`, on `grounds`, as [`Signer::sign`] signs a command.
    pub(crate) fn sign_import(
        &self,
        whom: &Addressee,
        step: &ImportStep,
        now: Deadline,
        grounds: &Grounds,
    ) -> Option<[Call; 2]> {
        let (signed, status) = self.ingress(whom, step.encode().ok()?, now);
        Some([Call::Submit(grounds.import(signed).ok()?.encode()), status])
    }

    /// `command`, the bytes of an ingress for `whom` that expires a
    /// lifetime after `now`, signed, and the call that asks what became of
    /// it.
    fn ingress(&self, whom: &Addressee, command: Vec<u8>, now: Deadline) -> (SignedIngress, Call) {
        let (ingress, status) = self.unsigned(command, now);
        let signed = SignedIngress::delegated(self.chain.clone(), &self.session, whom, ingress);
        (signed, status)
    }

    /// `command` as an ingress that expires a lifetime after `now`, not
    /// signed yet, and the call that asks what became of it.
    fn unsigned(&self, command: Vec<u8>, now: Deadline) -> (Ingress, Call) {
        let ingress = Ingress::new(
            moment(now).after(LIFETIME),
            self.nonces.next(),
            self.sender,
            command,
        );
        let status = Call::Status {
            ingress: *ingress.id().as_bytes(),
            expiry: ingress.expiry().get(),
        };
        (ingress, status)
    }
}

/// The reply a write stands for, once its ingress came to `status`; `None`
/// while it may still apply.
pub(crate) fn settled(status: Status) -> Option<Reply> {
    Some(match status {
        Status::Applied(outcome) => Reply::Applied(outcome),
        Status::Misrouted(shard) => Reply::Misrouted(shard),
        Status::Pending => return None,
        status @ (Status::Ungrounded
        | Status::Imported
        | Status::Unimported(_)
        | Status::Drafted(_)) => Reply::Status(status),
        Status::Unapplied => Reply::Failed("the shard did not apply the command".to_owned()),
        Status::Forbidden => Reply::Applied(Outcome::Aborted(Abort::Barred(Barred::Unallowed))),
        Status::Expired => Reply::Failed("the ingress expired before it applied".to_owned()),
        Status::Forgotten => Reply::Failed("what became of the ingress is forgotten".to_owned()),
    })
}

/// The longest a member keeps a caller waiting for what it asks of to come,
/// as one of [`Call::Watch`]: one that waits longer asks again.
const MOST_WATCH: Duration = Duration::from_secs(1);

/// The longest it keeps a node waiting for a change of what it watches.
const MOST_STIRRED: Duration = Duration::from_secs(10);

/// Runs `call` on `replica`, this node's member of a BFT committee: what
/// a member answers a client.
///
/// It takes the ingress a client signed, and tells what became of one,
/// besides what [`answer`] answers. What the call asks of may be yet to
/// come: the member waits for it on `time` for so long, and then says so.
pub async fn answer_bft<H: Host>(
    replica: &Replica<H>,
    call: Call,
    time: &impl crate::shards::time::Time,
) -> Reply {
    if let Call::Live(asked) = &call
        && let Some(within) = asked.within()
    {
        let _stirred = time
            .within(within.min(MOST_STIRRED), asked.stirred(replica))
            .await;
    }
    let mut bound = patience(&call).map(|(within, late)| (within.min(MOST_WATCH), late));
    if let Call::Query(query) = &call
        && let Some((within, late)) = bound.take()
    {
        // The wait is for its version: it then runs for as long as its fuel
        // lasts.
        match time.within(within, reached(replica, query.at())).await {
            Some(Ok(())) => {}
            Some(Err(_)) => return Reply::NoReplica,
            None => return late,
        }
    }
    let answer = pin!(answered(replica, call));
    match bound {
        Some((within, late)) => time.within(within, answer).await.unwrap_or(late),
        None => answer.await,
    }
}

/// A call that a member answers a guest of its node, as [`admit_guest`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Admitted {
    /// It is answered at once, out of what the shard holds: the answer may be
    /// long.
    Reads(Call),
    /// Its answer, a short one, may wait for something to come.
    Waits(Call),
}

/// Whether `replica` answers `call`, as [`answer_bft`] does, for a guest of
/// this node: someone its operator does not know.
///
/// The guest holds the last key of `chain`, if it showed whom it speaks for.
/// It reads what the shard's rules show it, and hands in what is signed as it
/// says.
///
/// # Errors
///
/// What the guest is told instead.
pub fn admit_guest<H: Host>(
    replica: &Replica<H>,
    chain: Option<&Chain>,
    call: Call,
) -> Result<Admitted, Reply> {
    let shows = |spans: &[Span]| replica.shows(chain, spans);
    admitted(call, shows, |order| replica.speaks(order))
}

/// Whether a guest is answered `call`, where `shows` says whether it may read
/// some keys, and `speaks` whether an order is of whom it says.
pub(crate) fn admitted(
    call: Call,
    shows: impl FnOnce(&[Span]) -> Result<(), Undone<Disallowed>>,
    speaks: impl FnOnce(&[u8]) -> bool,
) -> Result<Admitted, Reply> {
    let unallowed = || Reply::Refused(Abort::Barred(Barred::Unallowed));
    let spans = Tells::of(&call).spans().ok_or_else(unallowed)?;
    shows(&spans).map_err(|undone| match undone {
        Undone::Refused(_) => unallowed(),
        // This member cannot tell: another may.
        Undone::Fault(_) | _ => Reply::NoReplica,
    })?;
    if let Call::Submit(order) = &call {
        return if speaks(order) {
            Ok(Admitted::Waits(call))
        } else {
            Err(unallowed())
        };
    }
    Ok(if patience(&call).is_some() {
        Admitted::Waits(call)
    } else {
        Admitted::Reads(call)
    })
}

/// The answer of `replica` to `call`, once it can tell it.
async fn answered<H: Host>(replica: &Replica<H>, call: Call) -> Reply {
    match call {
        Call::Submit(order) => {
            let settled = match Order::decode(&order) {
                Ok(Order::Command(signed)) => replica.offer(signed).await,
                Ok(Order::Grounded(signed, grounds)) => {
                    replica.offer_grounded(signed, grounds).await
                }
                Ok(Order::Import(signed, grounds)) => replica.offer_import(signed, grounds).await,
                Ok(Order::Batch(batch)) => replica.offer_batch(batch).await,
                Ok(Order::Change(_) | _) | Err(_) => {
                    return Reply::Failed("a submission is a signed ingress".to_owned());
                }
            };
            match settled {
                Ok(Settled::Batch(settled)) => {
                    Reply::Statuses(settled.into_iter().map(told).collect())
                }
                Ok(settled) => Reply::Status(told(settled)),
                // Another member may have room.
                Err(Error::Busy) => Reply::NoReplica,
                Err(error) => Reply::Failed(error.to_string()),
            }
        }
        Call::Status { ingress, expiry } => Reply::Status(status(
            replica.status(IngressId::new(ingress), Time::new(expiry)),
        )),
        // `answer_bft` bounds the wait by `within`.
        Call::Watch { ingresses, .. } => Reply::Statuses(
            futures_util::future::join_all(ingresses.into_iter().map(|(ingress, expiry)| {
                replica.watch(IngressId::new(ingress), Time::new(expiry))
            }))
            .await
            .into_iter()
            .map(status)
            .collect(),
        ),
        Call::Certified(call) => certified(replica, &call).await,
        Call::Txn(..) | Call::Deliver(..) | Call::Mails(_) => certified(replica, &call).await,
        Call::Listed(windows, since) => listed(replica, &windows, since).await,
        Call::Successions(epoch) => successions(replica, Epoch::new(epoch)),
        Call::Reshaped => reshaped(replica),
        Call::Grounded(command, proofs) => decide(replica, *command, &proofs).await,
        Call::Rehearse(asked) => {
            let asked = match replica.recalled(asked.call()) {
                Some(answered) => asked.recalling(answered),
                None => *asked,
            };
            Box::pin(asked.answer(replica, replica.moment())).await
        }
        Call::Rollout(app) => rolled(replica, (None, &app)),
        Call::Within(area, asked) => match *asked {
            Call::Publish(asked) => publishing::within(replica, &area, asked).await,
            Call::Rollout(app) => match there(replica, &area).await {
                Ok(()) => rolled(replica, (Some(&area), &app)),
                Err(refused) => refused,
            },
            other @ (Call::Begin | _) => {
                told_of(replica, Call::Within(area, Box::new(other))).await
            }
        },
        apps @ (Call::Query(_)
        | Call::Live(_)
        | Call::Parting(_)
        | Call::Propose(Command::Call(_) | Command::Script(_))) => told_of(replica, apps).await,
        Call::Publish(asked) => publishing::answer(replica, asked).await,
        Call::Hearing(asked) => hearing::answer(replica, &asked).await,
        other @ (Call::Begin
        | Call::AsOf(_)
        | Call::Get { .. }
        | Call::Latest(..)
        | Call::Stored(_)
        | Call::LatestRange(_)
        | Call::LatestRanking(_)
        | Call::LatestIndexing(_)
        | Call::LatestSlice(..)
        | Call::LatestGraph(_)
        | Call::Moving(_)
        | Call::History(_)
        | Call::Fate(_)
        | Call::Locked(_)
        | Call::Search(_)
        | Call::Words(_)
        | Call::Route(_)
        | Call::Procedures
        | Call::Face(_)
        | Call::Editions(_)
        | Call::Readiness(_)
        | Call::Run(_)
        | Call::Share(_)
        | Call::Hold(_)
        | Call::Await { .. }
        | Call::Scan { .. }
        | Call::Parcel { .. }
        | Call::Digests(_)
        | Call::Propose(_)
        | Call::Accept { .. }
        | Call::Witness { .. }) => answer(replica, other).await.into_found(),
    }
}

/// Has `replica` write `command`, a decision with `proofs` as its grounds,
/// for a client that signs nothing, as it proposes any command for one.
/// The committee checks the proofs, whoever signs.
async fn decide<H: Host>(replica: &Replica<H>, command: Command, proofs: &[Vec<u8>]) -> Reply {
    let proofs: Option<Vec<_>> = proofs.iter().map(|bytes| proved::decode(bytes)).collect();
    let Some(grounds) = proofs.and_then(Grounds::new) else {
        return Reply::Failed("the grounds are garbled".to_owned());
    };
    let bytes = match command.encode() {
        Ok(encoded) => encoded.payload().to_vec(),
        Err(error) => return Reply::Failed(error.to_string()),
    };
    match replica.issue_grounded(bytes, &grounds).await {
        Ok(done) => settled(told(done)).unwrap_or(Reply::Status(Status::Pending)),
        Err(error) => Reply::Failed(error.to_string()),
    }
}

/// How far the last version of an app is that some people got before everybody
/// did, as `replica` holds of the space of an area, or of the shard's own.
fn rolled<H: Host>(replica: &Replica<H>, app: (Option<&Prefix>, &AppName)) -> Reply {
    replica.rollout(app).map_or_else(
        |_| Reply::Failed("how far the versions of the space are does not read".to_owned()),
        |rollout| Reply::Rollout(rollout.map(Box::new)),
    )
}

/// How each epoch after `epoch` succeeded the one before, as `replica`
/// knows, and its word that it sits in the last of them.
fn successions<H: Host>(replica: &Replica<H>, epoch: Epoch) -> Reply {
    let told = Onward::of(|most| replica.successions(epoch, most), replica.presence());
    match told.and_then(|told| told.encode()) {
        Ok(bytes) => Reply::Successions(bytes),
        Err(error) => Reply::Failed(error.to_string()),
    }
}

/// The splits, the handovers and the foundings that quorums of `replica`'s
/// committee endorsed, with their signatures, as far as it knows of any.
fn reshaped<H: Host>(replica: &Replica<H>) -> Reply {
    let mut bytes = Vec::new();
    let known = replica.reshaped();
    let written = put_count(&mut bytes, known.len())
        .and_then(|()| known.iter().try_for_each(|each| each.encode(&mut bytes)));
    match written {
        Ok(()) => Reply::Reshaped(bytes),
        Err(error) => Reply::Failed(error.to_string()),
    }
}

/// Proofs of the keys each of `windows` asks for, all of one state, as
/// `replica` answers them for a shard that acts on them, if it can: once its
/// committee said so at `since` or later.
async fn listed<H: Host>(replica: &Replica<H>, windows: &[Window], since: Deadline) -> Reply {
    let listed = replica.listed_since(windows, since).await;
    listed
        .and_then(|listed| {
            let mut bytes = Vec::new();
            listed.encode(&mut bytes).ok()?;
            Some(Reply::Listed(bytes))
        })
        .unwrap_or(Reply::Uncertified)
}

/// `call`, as `replica` answers it with a proof that its committee
/// vouches for, if it can.
///
/// It proves a [`Call::Txn`] once its committee vouches for a state that
/// shows the transaction as far as the call asks: until then it waits, as
/// long as the caller lets it ([`patience`]). So it does with what the
/// messages of a [`Call::Deliver`] came to ([`brought`]), and with a
/// [`Call::Mails`], once there is one.
async fn certified<H: Host>(replica: &Replica<H>, call: &Call) -> Reply {
    let Some(claim) = claim(call) else {
        return Reply::Uncertified;
    };
    let weight = proved::weight(call);
    let certified = if let Call::Txn(id, progress) = call {
        let shows = |shown: &Certified| {
            let standing = shown.claimed_txn(*id);
            progress.is_reached_at(standing.map(|standing| standing.stage()))
        };
        replica.certify_once(&claim, weight, shows).await
    } else if let Call::Deliver(ids, proof) = call {
        match brought(replica, (&claim, weight), (ids, proof)).await {
            Ok(brought) => brought,
            Err(Astray(held)) => return Reply::Misrouted(held),
        }
    } else if let Call::Mails(sought) = call {
        let shows = |shown: &Certified| match sought {
            Sought::Shard(daemon, after) => shown.claims_mails(daemon, *after),
            Sought::Area(..) => sought
                .window()
                .is_some_and(|window| shown.claims_any(&window)),
        };
        replica.certify_once(&claim, weight, shows).await
    } else {
        replica.certify(&claim, weight)
    };
    certified
        .and_then(|certified| {
            let mut bytes = Vec::new();
            certified.encode(&mut bytes).ok()?;
            Some(Reply::Certified(bytes))
        })
        .unwrap_or(Reply::Uncertified)
}

/// The proof of `claim`, of what the messages `ids` came to, on the word
/// of `weight`: `replica`'s shard takes them on `proof` first, unless it
/// took them all before.
///
/// It waits for those that came to something as the shard took them, and
/// for no other: one whose handler runs across shards, or that the shard
/// would not take yet, is not to hold up the rest. When none did, it waits for
/// the first that does.
///
/// # Errors
///
/// When the shard holds the keys of none of them, so that whoever brings them
/// looks for the one that does.
async fn brought<H: Host>(
    replica: &Replica<H>,
    (claim, weight): (&Claim, Weight),
    (ids, proof): (&BTreeSet<MessageId>, &[u8]),
) -> Result<Option<Certified>, Astray> {
    let every = Awaited::Each(ids.clone());
    let known = replica.certify(claim, weight);
    if let Some(known) = known.filter(|shown| every.is_among(|id| shown.claims_taken(id))) {
        return Ok(Some(known));
    }
    let carried = replica.carry(proof.to_vec()).await;
    let Some(awaited) = Awaited::of(ids, carried, replica.took(ids))? else {
        return Ok(None);
    };
    let shows = |shown: &Certified| awaited.is_among(|id| shown.claims_taken(id));
    Ok(replica.certify_once(claim, weight, shows).await)
}

/// The messages that a proof is to show what they came to.
#[derive(Debug, PartialEq, Eq)]
enum Awaited {
    /// Every one of these.
    Each(BTreeSet<MessageId>),
    /// One of these at least.
    Any(BTreeSet<MessageId>),
}

impl Awaited {
    /// Which of the messages `ids` to wait for, once bringing them
    /// `carried` so and the shard `took` some of them: `None` when nothing is
    /// to come of any.
    ///
    /// # Errors
    ///
    /// As [`brought`].
    fn of(
        ids: &BTreeSet<MessageId>,
        carried: Result<(), Error>,
        took: BTreeSet<MessageId>,
    ) -> Result<Option<Self>, Astray> {
        if took.is_empty() {
            return match carried {
                Ok(()) => Ok(Some(Self::Any(ids.clone()))),
                Err(why) => Astray::of(why).map_or(Ok(None), Err),
            };
        }
        Ok(Some(Self::Each(took)))
    }

    /// Whether they are among those that `came` to something.
    fn is_among(&self, came: impl Fn(MessageId) -> bool) -> bool {
        match self {
            Self::Each(ids) => ids.iter().all(|id| came(*id)),
            Self::Any(ids) => ids.iter().any(|id| came(*id)),
        }
    }
}

/// Messages were brought to this shard, which does not hold their keys.
#[derive(Debug, PartialEq, Eq)]
struct Astray(Shard);

impl Astray {
    /// What a shard that took nothing for `why` tells, if that is why.
    fn of(why: Error) -> Option<Self> {
        if let Error::Misrouted { shard } = why {
            Some(Self(*shard))
        } else {
            None
        }
    }
}

/// Waits until `replica` applied version `at`.
///
/// # Errors
///
/// Once the replica stopped.
async fn reached<H: Host>(replica: &Replica<H>, at: Version) -> oleaph_consensus::Result<()> {
    // Most ask of what it applied, which takes no look at the consensus.
    let mut moved = None;
    loop {
        let newest = replica.read(|state| KvStateOn::version(state.kv())).await?;
        if newest >= at {
            return Ok(());
        }
        // A wait begins before another look, so that it misses no move.
        if let Some(moved) = moved.take() {
            moved.await?;
        } else {
            moved = Some(replica.moves());
        }
    }
}

/// How long at most a member keeps the caller of `call` waiting for its
/// answer, with what it answers once that is over: `None` for a call it
/// answers as things stand.
fn patience(call: &Call) -> Option<(Duration, Reply)> {
    if let Call::Watch { ingresses, within } = call {
        // The ingresses have not all settled yet.
        let pending = vec![Status::Pending; ingresses.len()];
        return Some((*within, Reply::Statuses(pending)));
    }
    if matches!(call, Call::AsOf(_) | Call::Live(_)) {
        // Alike of every member, wherever its own clock is.
        let closed = Deadline::ZERO;
        return Some((WATCH, Reply::Unsettled(Unsettled::Open { closed })));
    }
    if let Call::Query(query) = call {
        // The members apply a height one soon after another.
        let newest = Version::ZERO;
        let ahead = Unreadable::Ahead {
            at: query.at(),
            newest,
        };
        return Some((SOON, Reply::Refused(Abort::Unreadable(ahead))));
    }
    let asked = if let Call::Certified(asked) = call {
        asked
    } else {
        call
    };
    let waits = matches!(
        asked,
        Call::Txn(..)
            | Call::Deliver(..)
            | Call::Listed(..)
            | Call::Hearing(Hearing::Said(..))
            | Call::Mails(_)
    );
    waits.then_some((WATCH, Reply::Uncertified))
}

/// The call that waits for what each of `asks`, each a [`Call::Status`],
/// asks of: `None` when one is not, or there are more than a
/// [`Call::Watch`] watches.
pub(crate) fn watch<'a>(asks: impl IntoIterator<Item = &'a Call>) -> Option<Call> {
    let ingresses = asks
        .into_iter()
        .map(|ask| {
            if let Call::Status { ingress, expiry } = *ask {
                Some((ingress, expiry))
            } else {
                None
            }
        })
        .collect::<Option<Vec<_>>>()?;
    (ingresses.len() <= crate::remote::MOST_WATCHED).then_some(Call::Watch {
        ingresses,
        within: WATCH,
    })
}

#[cfg(test)]
mod tests {
    use oleaph_bft::{Addressee, Committee, Domain, Epoch, Grounds, Order, Time, Vouchers};
    use oleaph_consensus::NodeId;
    use oleaph_crypto::{Algorithm, Principal, SigningKey, Trust};
    use oleaph_shard::{Shard, ShardId, SpaceId};
    use oleaph_storage::{
        Abort, Barred, Command, Deadline, MessageId, Outcome, Unsettled, Version, WriteBatch,
    };

    use std::collections::BTreeSet;
    use std::time::Duration;

    use super::{Astray, Awaited, Error, Signer, patience, settled};
    use crate::remote::{AsOf, Call, Reply, Status};

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_seed(Algorithm::MlDsa65, [seed; 32])
    }

    #[test]
    fn a_message_is_astray_only_where_its_keys_are_not() {
        let held = Shard::first();
        let misrouted = Error::Misrouted {
            shard: Box::new(held.clone()),
        };
        assert_eq!(Astray::of(misrouted), Some(Astray(held)));
        assert_eq!(Astray::of(Error::Failed("no proof".into())), None);
    }

    fn messages(ids: &[u8]) -> BTreeSet<MessageId> {
        ids.iter().map(|id| MessageId::new([*id; 20])).collect()
    }

    #[test]
    fn a_member_waits_for_the_messages_its_shard_took_and_no_others() {
        let ids = messages(&[1, 2, 3]);
        let failed = || Err(Error::Failed("another brought them".into()));
        let held = Shard::first();
        let astray = || {
            Err(Error::Misrouted {
                shard: Box::new(held.clone()),
            })
        };
        for carried in [Ok(()), failed(), astray()] {
            let awaited = Awaited::of(&ids, carried, messages(&[1, 3]));
            assert_eq!(awaited, Ok(Some(Awaited::Each(messages(&[1, 3])))));
        }
        let none = BTreeSet::new;
        assert_eq!(
            Awaited::of(&ids, Ok(()), none()),
            Ok(Some(Awaited::Any(ids.clone()))),
            "for the first that comes to something"
        );
        assert_eq!(Awaited::of(&ids, failed(), none()), Ok(None));
        assert_eq!(Awaited::of(&ids, astray(), none()), Err(Astray(held)));
    }

    #[test]
    fn a_proof_shows_each_message_awaited_or_any() {
        let came = |ids: &[u8]| {
            let came = messages(ids);
            move |id| came.contains(&id)
        };
        let each = Awaited::Each(messages(&[1, 2]));
        assert!(each.is_among(came(&[1, 2, 3])));
        assert!(!each.is_among(came(&[1, 3])));
        let any = Awaited::Any(messages(&[1, 2]));
        assert!(any.is_among(came(&[2])));
        assert!(!any.is_among(came(&[3])));
    }

    /// `shard`, by the committee of the one member with [`key`] `member`.
    fn kept(shard: &Shard, member: u8) -> Addressee {
        let members = [(NodeId::new(1), key(member).verifying_key())].into();
        let committee = Committee::new(members).unwrap();
        Addressee::new(
            shard,
            &Vouchers::new(Epoch::FIRST, committee, Domain::new([1; 32])),
        )
    }

    //= docs/architecture.md#consensus
    //# a write signed for one cluster applies in no other
    #[test]
    fn a_signed_write_speaks_for_its_key_in_its_shard_alone() {
        let shard = Shard::whole(SpaceId::new(2), ShardId::new(5));
        let whom = kept(&shard, 1);
        let command = Command::Kv(WriteBatch::new().put("k", "v"));
        let writer = Signer::key(key(1));
        let [submit, status] = writer
            .sign(&whom, command.clone(), Deadline::from_millis(3), None)
            .unwrap();
        let Call::Submit(order) = submit else {
            panic!("{submit:?}");
        };
        let Ok(Order::Command(signed)) = Order::decode(&order) else {
            panic!("not a command");
        };
        let now = Time::new(3_000_000);
        let ingress = signed.verify(&whom, now, &Trust::keys_only()).unwrap();
        assert_eq!(
            ingress.sender(),
            Principal::of(&key(1).verifying_key()),
            "the key's principal"
        );
        assert_eq!(
            ingress.command(),
            command.clone().encode().unwrap().payload(),
            "the command"
        );
        assert_eq!(
            ingress.expiry(),
            now.after(oleaph_bft::LIFETIME),
            "a lifetime from now"
        );
        assert_eq!(
            status,
            Call::Status {
                ingress: *ingress.id().as_bytes(),
                expiry: ingress.expiry().get(),
            },
            "asks after this ingress"
        );
        let another = Shard::whole(SpaceId::new(2), ShardId::new(6));
        for elsewhere in [kept(&another, 1), kept(&shard, 2)] {
            let there = signed.verify(&elsewhere, now, &Trust::keys_only());
            assert!(there.is_err(), "no other shard, nor another cluster's");
        }
        let [_, again] = writer
            .sign(&whom, command, Deadline::from_millis(3), None)
            .unwrap();
        assert_ne!(again, status, "a fresh nonce each time");
    }

    #[test]
    fn a_write_on_grounds_is_signed_with_them() {
        let whom = kept(&Shard::first(), 1);
        let command = Command::Kv(WriteBatch::new().put("k", "v"));
        let grounds = Grounds::new(Vec::new()).unwrap();
        let [submit, _] = Signer::key(key(1))
            .sign(&whom, command, Deadline::from_millis(3), Some(&grounds))
            .unwrap();
        let Call::Submit(order) = submit else {
            panic!("{submit:?}");
        };
        assert!(
            matches!(Order::decode(&order), Ok(Order::Grounded(..))),
            "grounded"
        );
    }

    #[test]
    fn a_counting_signer_numbers_its_ingress_alike_in_every_run() {
        let whom = kept(&Shard::first(), 1);
        let command = Command::Kv(WriteBatch::new().put("k", "v"));
        let calls = |writer: &Signer| {
            (0..2)
                .map(|_| {
                    writer
                        .sign(&whom, command.clone(), Deadline::from_millis(3), None)
                        .unwrap()
                })
                .collect::<Vec<_>>()
        };
        let once = calls(&Signer::key(key(1)).counting(7));
        assert_eq!(once, calls(&Signer::key(key(1)).counting(7)), "alike");
        assert_ne!(once[0], once[1], "numbered");
        assert_ne!(once, calls(&Signer::key(key(1)).counting(8)), "by origin");
    }

    #[test]
    fn a_member_that_cannot_read_a_moment_in_time_says_so_as_any_other_would() {
        let asked = Call::AsOf(AsOf::new(Deadline::from_millis(9), Vec::new()));
        let closed = Deadline::ZERO;
        let open = Reply::Unsettled(Unsettled::Open { closed });
        assert_eq!(patience(&asked), Some((Duration::from_millis(750), open)));
        assert_eq!(patience(&Call::Begin), None, "answered as things stand");
    }

    #[test]
    fn a_status_settles_a_write_unless_it_is_pending() {
        let committed = Outcome::Committed(Version::new(4));
        let shard = Shard::first();
        assert_eq!(
            settled(Status::Applied(committed.clone())),
            Some(Reply::Applied(committed)),
            "applied"
        );
        assert_eq!(
            settled(Status::Misrouted(shard.clone())),
            Some(Reply::Misrouted(shard)),
            "misrouted"
        );
        assert_eq!(settled(Status::Pending), None, "pending");
        assert_eq!(
            settled(Status::Ungrounded),
            Some(Reply::Status(Status::Ungrounded)),
            "the coordinator offers grounds"
        );
        assert_eq!(
            settled(Status::Forbidden),
            Some(Reply::Applied(Outcome::Aborted(Abort::Barred(
                Barred::Unallowed
            )))),
            "refused for good"
        );
        for failed in [Status::Unapplied, Status::Expired, Status::Forgotten] {
            assert!(
                matches!(settled(failed.clone()), Some(Reply::Failed(_))),
                "{failed:?}"
            );
        }
    }
}
