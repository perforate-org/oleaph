//! A member as a node runs it: the [`Member`] told of the messages and
//! the timers of its [`Host`], and the clients that gave it commands
//! told what became of them.
//!
//! Every replica takes writes: a command travels with the next block
//! its member makes, and returns once a height that holds it is
//! applied.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use futures_channel::oneshot;
use oleaph_consensus::{Error, NodeId, Peer, Result};
use oleaph_crypto::{Principal, Signature, SigningKey};
use oleaph_shard::{Ceiling, Split};
use parking_lot::Mutex;

use super::{Done, Member, Told};
use crate::chain::block::{Ingress, IngressId, Nonce, Order, SignedBatch, SignedIngress};
use crate::checkpoint::Height;
use crate::committee::{Change, ChangeCertificate, Division, Domain, Endorsement, Signatures};
use crate::dag::{Given, Message, Round};
use crate::rejection::Rejection;
use crate::replica::{
    Amendment, AmendmentCertificate, LIFETIME, Ledger, Listed, Lookup, Parted, Settled, Terms,
    Unlisted,
};
use crate::view::{Epoch, Time};

/// How long a member waits for the leaders of a round the first time.
const FIRST_WAIT: Duration = Duration::from_secs(1);

/// How long it waits for them at most, after waits that ran out.
const LONGEST_WAIT: Duration = Duration::from_secs(8);

/// What a replica needs from the node it runs on.
///
/// The calls are made while the replica handles an event, so they must
/// not block or call back into the replica: queue the message, arm the
/// timer, and return. The node also calls [`Replica::beat`] now and
/// then, as often as the member was opened to ask again.
pub trait Host: Send + Sync {
    /// Sends `message` to `to`. Delivery may fail: the member asks again
    /// for what it needs.
    fn send(&self, to: NodeId, message: &Message);

    /// Learns that `node`, a member of the committee the replica
    /// follows, is at `peer`, in place of wherever it was:
    /// [`Host::send`] reaches it there from now on.
    fn meet(&self, node: NodeId, peer: &Peer);

    /// Learns of `parted`, a shard a split of this one made as a height
    /// took a listing, for the node to start a replica of, if it sits
    /// in its committee. Every member learns of the same at the same
    /// height, and again of those the heights hold that it applies
    /// anew when it starts again; of one a state it took is past, the
    /// node learns by [`Replica::splits`].
    fn part(&self, parted: &Parted);

    /// Calls [`Replica::expire`] with `round` once `after` has passed. A
    /// later call replaces the timer.
    fn wake(&self, round: Round, after: Duration);

    /// The key the node signs the ingress it issues with, as a caller
    /// that the shard's writers may name.
    fn caller(&self) -> &SigningKey;

    /// The time on the node's clock, by which the member dates the
    /// blocks it makes.
    fn now(&self) -> Time {
        Time::of(SystemTime::now())
    }
}

/// The failure a rejection is.
fn refused(rejection: Rejection) -> Error {
    Error::Failed(rejection.to_string().into())
}

/// The failure an order that does not encode is.
fn unwritten(error: std::io::Error) -> Error {
    Error::Failed(error.into())
}

/// Whether a replica still runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Health {
    Running,
    /// Its journal failed to write: it might forget what it would send,
    /// so it sends nothing until it is opened again.
    Stopped,
}

#[derive(Debug)]
struct Inner {
    member: Member,
    /// The commands given here, by their bytes, with whoever waits for
    /// each to run.
    waiting: BTreeMap<Vec<u8>, Vec<oneshot::Sender<Settled>>>,
    health: Health,
}

impl Inner {
    /// Why it takes no command, if it takes none.
    fn check(&self) -> Result<()> {
        if self.health == Health::Stopped {
            return Err(Error::Failed(
                "the replica stopped: its journal failed to write".into(),
            ));
        }
        if let Some(epoch) = self.member.retired() {
            return Err(Error::Failed(
                format!("the replica retired: the committee of {epoch} leaves it out").into(),
            ));
        }
        if !self.member.seated() {
            return Err(Error::Failed(
                "the replica follows a committee that does not hold it".into(),
            ));
        }
        Ok(())
    }

    /// Tells whoever waits for the commands that ran how they settled,
    /// and nobody of the ones that will not run. A waiter that gave up
    /// no longer listens.
    fn tell(&mut self, done: &Done) {
        let heights = done.settled().iter();
        for ran in heights.flat_map(|(_, ran)| ran) {
            for waiter in self.waiting.remove(ran.command()).unwrap_or_default() {
                let _gone = waiter.send(ran.settled().clone());
            }
        }
        // A state taken from the others does not say what ran on the
        // way to it, and the blocks of an epoch that ended run no more.
        if done.leapt().is_some() || done.succeeded().is_some() {
            self.waiting.clear();
        }
    }

    /// Stops: whoever waits learns of it.
    fn halt(&mut self) {
        self.health = Health::Stopped;
        self.waiting.clear();
    }
}

/// A replica of one shard, replicated by the consensus of its
/// committee's DAG.
#[derive(Debug)]
pub struct Replica<H> {
    host: H,
    inner: Mutex<Inner>,
}

impl<H: Host> Replica<H> {
    /// Starts `member` on `host`.
    pub fn start(member: Member, host: H) -> Self {
        let inner = Inner {
            member,
            waiting: BTreeMap::new(),
            health: Health::Running,
        };
        let replica = Self {
            host,
            inner: Mutex::new(inner),
        };
        {
            let started = &mut replica.inner.lock();
            replica.meet(started);
            replica.handle(started, Told::Start);
        }
        replica
    }

    /// Stops the replica, and returns its ledger: what its node opens
    /// the member with again.
    #[must_use]
    pub fn stop(self) -> Ledger {
        self.inner.into_inner().member.stop()
    }

    /// Takes in `message`, which the transport authenticated as `from`'s.
    pub fn receive(&self, from: NodeId, message: Message) {
        self.handle(&mut self.inner.lock(), Told::Heard(from, message));
    }

    /// Takes in each of `messages`, in order, under one hold of its
    /// state: what a transport gathered while the replica was busy.
    pub fn receive_all(&self, messages: impl IntoIterator<Item = (NodeId, Message)>) {
        let inner = &mut self.inner.lock();
        for (from, message) in messages {
            self.handle(inner, Told::Heard(from, message));
        }
    }

    /// Waits for the leaders of `round` no longer.
    pub fn expire(&self, round: Round) {
        self.handle(&mut self.inner.lock(), Told::Expired(round));
    }

    /// Asks again for what did not come, and tells the others what the
    /// member holds, for them to send what it missed.
    pub fn beat(&self) {
        let inner = &mut self.inner.lock();
        if inner.health == Health::Stopped {
            return;
        }
        let done = inner.member.beat(self.host.now());
        if self.act(inner, done).is_some() {
            for (to, message) in inner.member.says() {
                self.host.send(to, &message);
            }
        }
    }

    /// The epoch the replica follows.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.inner.lock().member.epoch()
    }

    /// The height its ledger is at.
    #[must_use]
    pub fn height(&self) -> Height {
        self.inner.lock().member.height()
    }

    /// This replica's consent to `change`, which ends the epoch it
    /// follows: one of the endorsements a [`ChangeCertificate`] needs.
    ///
    /// # Errors
    ///
    /// As [`Consent::endorse`](crate::dag::Consent::endorse).
    pub fn endorse(&self, change: &Change) -> std::result::Result<Endorsement, Rejection> {
        self.inner.lock().member.consent().endorse(change)
    }

    /// Whether the heights this replica applied in its epoch hold its
    /// own endorsement of `change`, through [`Replica::second`], as its
    /// latest.
    #[must_use]
    pub fn seconded(&self, change: &Change) -> bool {
        self.inner.lock().member.consent().seconded(change)
    }

    /// Endorses `change` through the shard's blocks, and waits until a
    /// height holds the endorsement: once a quorum of the committee
    /// endorsed one change so, each member offers it, with their
    /// signatures, and the committee commits it as [`Replica::change`]
    /// does.
    ///
    /// # Errors
    ///
    /// As [`Replica::endorse`], or [`Replica::offer`].
    pub async fn second(&self, change: Change) -> Result<()> {
        let endorsed = self.endorse(&change);
        let endorsement = endorsed.map_err(refused)?;
        self.endorsed(&Order::Endorse(change, endorsement)).await
    }

    /// Whether the heights this replica applied in its epoch hold its
    /// own endorsement of `division`, through [`Replica::divide`], as
    /// its latest of a split.
    #[must_use]
    pub fn divides(&self, division: &Division) -> bool {
        self.inner.lock().member.consent().divides(division)
    }

    /// The split a quorum of the committee endorsed through
    /// [`Replica::divide`], in the heights this replica applied in its
    /// epoch, with their signatures: what the registry takes to record
    /// it.
    #[must_use]
    pub fn divided(&self) -> Option<(Division, Signatures)> {
        let member = &self.inner.lock().member;
        member.consent().divided(&member.shard())
    }

    /// The split of the shard to endorse, as this replica applied it,
    /// if an import's sender asked one or its state is above `ceiling`:
    /// the one the most members endorse already, if any does, so that
    /// the members' endorsements gather into one, or else at the key
    /// the sender asked, or else at the key that halves the state.
    #[must_use]
    pub fn division(&self, ceiling: Ceiling) -> Option<Division> {
        let member = &self.inner.lock().member;
        let at = member.split_point(ceiling)?;
        let shard = member.shard();
        let ours = || Division::new(shard.id(), shard.epoch(), at);
        Some(member.consent().division(&shard).unwrap_or_else(ours))
    }

    /// Endorses `division` through the shard's blocks, and waits until
    /// a height holds the endorsement: once a quorum of the committee
    /// endorsed one split so, [`Replica::divided`] has it.
    ///
    /// # Errors
    ///
    /// As [`Consent::divide`](crate::dag::Consent::divide), or
    /// [`Replica::offer`].
    pub async fn divide(&self, division: Division) -> Result<()> {
        let endorsed = self.inner.lock().member.consent().divide(&division);
        let endorsement = endorsed.map_err(refused)?;
        self.endorsed(&Order::Divide(division, endorsement)).await
    }

    /// Submits `endorsement`, an order that endorses, and waits until a
    /// height holds it.
    async fn endorsed(&self, endorsement: &Order) -> Result<()> {
        let settled = self.submit(endorsement).await?;
        if settled == Settled::Endorsed {
            return Ok(());
        }
        Err(Error::Failed(
            format!("the endorsement settled as {settled:?}").into(),
        ))
    }

    /// Submits `change`, which ends the epoch, and waits until a height
    /// holds it. The committee of the epoch it starts goes on from that
    /// height; this replica goes on in it, or retires if that committee
    /// leaves it out.
    ///
    /// # Errors
    ///
    /// When the committee cannot make the change, or committed another
    /// first, or as [`Replica::offer`].
    pub async fn change(&self, change: ChangeCertificate) -> Result<Epoch> {
        let admitted = self.inner.lock().member.consent().admits(&change);
        admitted.map_err(refused)?;
        let settled = self.submit(&Order::Change(change)).await?;
        if let Settled::Change(epoch) = settled {
            return Ok(epoch);
        }
        if let Settled::Refused(rejection) = settled {
            return Err(refused(rejection));
        }
        Err(Error::Failed(
            format!("the change settled as {settled:?}").into(),
        ))
    }

    /// The terms the shard decides its parts of transactions across
    /// shards on, as of the last height this replica applied.
    #[must_use]
    pub fn terms(&self) -> Terms {
        self.inner.lock().member.terms()
    }

    /// This replica's consent to `amendment`: one of the signatures an
    /// [`AmendmentCertificate`] needs. The ledger makes it only if it
    /// amends the terms of [`Replica::terms`].
    ///
    /// # Errors
    ///
    /// As [`Replica::countersign`].
    pub fn consent(
        &self,
        amendment: &Amendment,
    ) -> std::result::Result<(NodeId, Signature), Rejection> {
        self.countersign(|domain| amendment.statement(domain))
    }

    /// This replica's signature on what `statement` makes of the domain
    /// of its epoch, as a member of that epoch's committee.
    ///
    /// # Errors
    ///
    /// [`Rejection::Stranger`] when the committee of its epoch does not
    /// hold it.
    pub fn countersign(
        &self,
        statement: impl FnOnce(Domain) -> Vec<u8>,
    ) -> std::result::Result<(NodeId, Signature), Rejection> {
        self.inner.lock().member.consent().countersign(statement)
    }

    /// Submits `certificate`, an amendment to the shard's terms, and
    /// waits until a height holds it: the serial of the terms it made.
    ///
    /// # Errors
    ///
    /// When the committee did not sign it, or it amends other terms, or
    /// as [`Replica::offer`].
    pub async fn amend(&self, certificate: AmendmentCertificate) -> Result<u64> {
        let signed = self.inner.lock().member.consent().amends(&certificate);
        signed.map_err(refused)?;
        let order = certificate.order().map_err(unwritten)?;
        let settled = self.submit(&order).await?;
        if let Settled::Amended(serial) = settled {
            return Ok(serial);
        }
        if let Settled::Refused(rejection) = settled {
            return Err(refused(rejection));
        }
        Err(Error::Failed(
            format!("the amendment settled as {settled:?}").into(),
        ))
    }

    /// The registry's version the shard would take from `listed`, as of
    /// the last height this replica applied: one later than its terms
    /// follow. A member offers only a listing that brings one.
    ///
    /// # Errors
    ///
    /// Why the ledger would not take it now.
    pub fn listing(&self, listed: &Listed) -> std::result::Result<u64, Unlisted> {
        self.inner.lock().member.listing(listed)
    }

    /// The splits of the shard's span that `listed` proves its registry
    /// records, earliest first: its node replicates the shards they
    /// made, though it took the state past a split rather than make it.
    ///
    /// # Errors
    ///
    /// Why the proofs prove nothing of the registry.
    pub fn splits(&self, listed: &Listed) -> std::result::Result<Vec<Split>, Unlisted> {
        self.inner.lock().member.splits(listed)
    }

    /// Submits `listed`, proofs of what the registry the shard's terms
    /// follow lists for it, and waits until a height holds it: the
    /// version of the registry the terms follow then.
    ///
    /// # Errors
    ///
    /// When the ledger does not take the proofs, or as
    /// [`Replica::offer`].
    pub async fn list(&self, listed: &Listed) -> Result<u64> {
        let order = listed.order().map_err(unwritten)?;
        let settled = self.submit(&order).await?;
        if let Settled::Listed(version, _) = settled {
            return Ok(version);
        }
        if let Settled::Unlisted(unlisted) = settled {
            return Err(Error::Failed(unlisted.to_string().into()));
        }
        Err(Error::Failed(
            format!("the proofs settled as {settled:?}").into(),
        ))
    }

    /// What became of the ingress `id`, which expires at `expiry`, as of
    /// the last height this replica applied.
    #[must_use]
    pub fn status(&self, id: IngressId, expiry: Time) -> Lookup {
        self.inner.lock().member.status(id, expiry)
    }

    /// Signs `command` as an ingress of this node's caller, offers it as
    /// [`Replica::offer`] does, and waits for what became of it.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn issue(&self, command: Vec<u8>) -> Result<Settled> {
        let expiry = self.host.now().after(LIFETIME);
        let caller = self.host.caller();
        let sender = Principal::of(&caller.verifying_key());
        let ingress = Ingress::new(expiry, Nonce::fresh(), sender, command);
        let shard = self.inner.lock().member.shard();
        self.offer(SignedIngress::sign(caller, &shard, ingress))
            .await
    }

    /// Hands the committee `signed`, an ingress its sender signed, and
    /// waits until a height held it: what became of it then. A client
    /// asks the committee's other members too, so a replica that lies
    /// about it is outvoted.
    ///
    /// # Errors
    ///
    /// When the replica stopped, retired or sits in no committee, when
    /// the order is longer than a member carries, or when the replica
    /// took the state from the others or went on to the next epoch
    /// while it waited: the command may have run or not.
    pub async fn offer(&self, signed: SignedIngress) -> Result<Settled> {
        self.submit(&Order::Command(signed)).await
    }

    /// Offers `batch`, ingresses one key signed together, as
    /// [`Replica::offer`] offers one: [`Settled::Batch`] tells what became
    /// of each, unless the batch as a whole was forged or garbled.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn offer_batch(&self, batch: SignedBatch) -> Result<Settled> {
        self.submit(&Order::Batch(batch)).await
    }

    /// Offers `signed`, a decision on a transaction across shards, with
    /// `grounds`, the bytes of the grounds it needs, as
    /// [`Replica::offer`] does.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn offer_grounded(&self, signed: SignedIngress, grounds: Vec<u8>) -> Result<Settled> {
        self.submit(&Order::Grounded(signed, grounds)).await
    }

    /// Offers `signed`, a step of an import, with `grounds`, the bytes
    /// of the grounds a settle needs, as [`Replica::offer`] does.
    ///
    /// # Errors
    ///
    /// As [`Replica::offer`].
    pub async fn offer_import(&self, signed: SignedIngress, grounds: Vec<u8>) -> Result<Settled> {
        self.submit(&Order::Import(signed, grounds)).await
    }

    /// Submits `order` and waits until a height ran it.
    async fn submit(&self, order: &Order) -> Result<Settled> {
        self.submit_bytes(order.encode()).await
    }

    /// Submits `command`, an order as it encodes, and waits until a
    /// height ran it.
    async fn submit_bytes(&self, command: Vec<u8>) -> Result<Settled> {
        let receiver = self.enqueue(command)?;
        receiver.await.map_err(|_closed| {
            self.inner.lock().check().err().unwrap_or_else(|| {
                Error::Failed(
                    "the outcome is unknown: the replica went on without the blocks that tell"
                        .into(),
                )
            })
        })
    }

    /// Waits for `command` and gives it to the member.
    fn enqueue(&self, command: Vec<u8>) -> Result<oneshot::Receiver<Settled>> {
        let given = Given::new(command.clone());
        let told = match given.map_err(|long| Error::Failed(long.to_string().into()))? {
            Given::Short(short) => Told::Submitted(short),
            Given::Long(parcel) => Told::Consigned(parcel),
        };
        let (sender, receiver) = oneshot::channel();
        let mut inner = self.inner.lock();
        inner.check()?;
        inner.waiting.entry(command).or_default().push(sender);
        self.handle(&mut inner, told);
        drop(inner);
        Ok(receiver)
    }

    /// Tells the member of `told`, and does what it is to.
    fn handle(&self, inner: &mut Inner, told: Told) {
        if inner.health == Health::Stopped {
            return;
        }
        let done = inner.member.handle(self.host.now(), told);
        let _stopped = self.act(inner, done);
    }

    /// Sends what `done` has to send, arms its timer and tells the
    /// clients what ran; or stops and returns `None`, if the member
    /// could not write down what it did.
    fn act(&self, inner: &mut Inner, done: oleaph_wal::Result<Done>) -> Option<()> {
        let Ok(done) = done else {
            inner.halt();
            return None;
        };
        for (to, message) in done.sends() {
            self.host.send(*to, message);
        }
        if let Some(wait) = done.timer() {
            self.host
                .wake(wait.round(), wait.lasts(FIRST_WAIT, LONGEST_WAIT));
        }
        if done.succeeded().is_some() {
            self.meet(inner);
        }
        let heights = done.settled().iter();
        let ran = heights.flat_map(|(_, ran)| ran);
        for parted in ran.flat_map(|each| each.settled().parted()) {
            self.host.part(parted);
        }
        inner.tell(&done);
        Some(())
    }

    /// Tells the host where the members of the committee the replica
    /// follows are, as the change that began its epoch says.
    fn meet(&self, inner: &Inner) {
        for (node, peer) in inner.member.peers() {
            self.host.meet(node, &peer);
        }
    }
}

#[cfg(test)]
mod tests;
