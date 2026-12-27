//! Which writes to Byzantine fault tolerant shards a client signs, and how
//! it writes them.
//!
//! A write no one signed goes to one node, which writes it in its own name.
//! That one node could change it, make up what became of it, or stop with
//! it, so a client trusts none with a write but the node it runs in. A
//! signed write goes to as many members as must agree, and means the same
//! whoever carries it.

use std::collections::BTreeSet;

use oleaph_bft::Grounds;
use oleaph_consensus::NodeId;
use oleaph_shard::{Shard, ShardId};

use super::Client;
use super::batch::{Joined, Turn, yielded};
use crate::proved;
use crate::remote::{Call, Reach, Reply};
use crate::shards::time::Time;
use crate::signed::Signer;

/// The writes a client signs.
#[derive(Debug)]
pub(super) enum Signs {
    /// None: a node writes for it, in the node's name.
    Nothing,
    /// Those to the shards that the node it runs in does not keep. That
    /// node writes the others.
    Abroad(Signer),
    /// All.
    All(Signer),
}

impl Signs {
    /// Who a client that signs all it writes writes as.
    pub(super) const fn all(&self) -> Option<&Signer> {
        if let Self::All(signer) = self {
            Some(signer)
        } else {
            None
        }
    }

    /// Who a client in the node `beside` signs a write to the shard that
    /// `committee` keeps as, if it signs it.
    pub(super) fn to(
        &self,
        beside: Option<NodeId>,
        committee: &BTreeSet<NodeId>,
    ) -> Option<&Signer> {
        match self {
            Self::Nothing => None,
            Self::Abroad(signer) => {
                let home = beside.is_some_and(|me| committee.contains(&me));
                (!home).then_some(signer)
            }
            Self::All(signer) => Some(signer),
        }
    }
}

impl<R, T> Client<R, T> {
    /// The client, signing its writes to Byzantine fault tolerant shards
    /// as `signer`. Without one, a node writes for it, in the node's name.
    #[must_use]
    pub fn signing(mut self, signer: Signer) -> Self {
        self.signs = Signs::All(signer);
        self
    }

    /// The client, signing as `signer` its writes to the Byzantine fault
    /// tolerant shards that the node it runs in, which [`Client::beside`]
    /// names, does not keep. That node writes for it to those it keeps, in
    /// the node's name.
    #[must_use]
    pub fn signing_abroad(mut self, signer: Signer) -> Self {
        self.signs = Signs::Abroad(signer);
        self
    }
}

impl<R: Reach, T: Time> Client<R, T> {
    /// Writes `call`, a proposal, to the shard `shard` that `committee`
    /// keeps, as an ingress `signer` signs: hands it to as many
    /// members as must agree, then asks what became of it until one
    /// member proves, or enough agree, it settled.
    pub(super) async fn write(
        &self,
        committee: &BTreeSet<NodeId>,
        shard: ShardId,
        call: Call,
        signer: &Signer,
    ) -> Option<Reply> {
        let (command, grounds) = match call {
            Call::Propose(command) => (command, None),
            Call::Grounded(command, proofs) => {
                let proofs: Option<Vec<_>> =
                    proofs.iter().map(|bytes| proved::decode(bytes)).collect();
                (*command, Some(Grounds::new(proofs?)?))
            }
            Call::Begin
            | Call::Get { .. }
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
            | Call::Editions(_)
            | Call::Readiness(_)
            | Call::Lacking(_)
            | Call::Run(_)
            | Call::Rehearse(_)
            | Call::Share(_)
            | Call::Await { .. }
            | Call::Scan { .. }
            | Call::Submit(_)
            | Call::Status { .. }
            | Call::Watch { .. }
            | Call::Certified(_)
            | Call::Txn(..)
            | Call::Deliver(..)
            | Call::Listed(..)
            | Call::Successions(_)
            | Call::Reshaped
            | Call::Parcel { .. }
            | Call::Digests(_)
            | Call::Accept { .. }
            | Call::Witness { .. } => return None,
        };
        let target = self.target(shard)?;
        if grounds.is_some() {
            let calls = signer.sign(&target, command, self.time.now(), grounds.as_ref())?;
            return self.settle_one(committee, shard, calls).await;
        }
        let bytes = command.encode().ok()?.payload().to_vec();
        self.batched(committee, &target, signer, bytes).await
    }

    /// Writes `command`, the bytes of a command, to the shard `target`
    /// that `committee` keeps, signed by `signer` with the writes to it
    /// that wait meanwhile, as the docs of [`batch`] tell.
    pub(super) async fn batched(
        &self,
        committee: &BTreeSet<NodeId>,
        target: &Shard,
        signer: &Signer,
        command: Vec<u8>,
    ) -> Option<Reply> {
        let shard = target.id();
        // From here on the signing, once this write's, goes on to the next
        // write however this one ends: `lead` gives it back when dropped.
        let (mine, lead) = match self.batching.join(shard, command, self.time.now()) {
            Joined::Lead(mine, lead) => (mine, lead),
            Joined::First(turn, taken) => match self.patient(shard, turn, taken).await? {
                Turn::Lead(mine, lead) => (mine, lead),
                Turn::Told(reply) => return reply,
            },
            Joined::Wait(turn) => match turn.await.ok()? {
                Turn::Lead(mine, lead) => (mine, lead),
                Turn::Told(reply) => return reply,
            },
        };
        // The writes ready at the same moment join it first.
        yielded().await;
        let bound = (committee, self.time.now());
        let (flight, others) = self.batching.lead(&lead, bound, |others| {
            let lengths = std::iter::once(mine.len()).chain(others);
            oleaph_bft::SignedBatch::share(lengths).saturating_sub(1)
        });
        let commands = std::iter::once(mine)
            .chain(others.iter().map(|other| other.command().to_vec()))
            .collect();
        let calls = signer.sign_batch(target, commands, self.time.now());
        // Signed: the writes that came meanwhile sign theirs.
        drop(lead);
        let Some((submit, asks)) = calls else {
            for other in others {
                other.tell(None);
            }
            return None;
        };
        let mut replies = self
            .settle_each(committee, shard, submit, asks)
            .await
            .into_iter();
        let reply = replies.next().flatten();
        // The writes that queued meanwhile go in the next batch.
        flight.land(self.time.now());
        for (other, told) in others.into_iter().zip(replies) {
            other.tell(told);
        }
        reply
    }
}
