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

/// Writes `call`, a proposal, to the shard `shard` that `committee`
/// keeps, as an ingress `signer` signs: hands it to as many
/// members as must agree, then asks what became of it until one
/// member proves, or enough agree, it settled.
pub(super) async fn write<R: Reach, T: Time>(
    (client, signer): (&Client<R, T>, &Signer),
    committee: &BTreeSet<NodeId>,
    shard: ShardId,
    call: Call,
) -> Option<Reply> {
    let (command, grounds) = match call {
        Call::Propose(command) => (command, None),
        Call::Grounded(command, proofs) => {
            let proofs: Option<Vec<_>> = proofs.iter().map(|bytes| proved::decode(bytes)).collect();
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
    let target = client.target(shard)?;
    if grounds.is_some() {
        let calls = signer.sign(&target, command, client.time.now(), grounds.as_ref())?;
        return client.settle_one(committee, shard, calls).await;
    }
    let bytes = command.encode().ok()?.payload().to_vec();
    batched((client, signer), committee, &target, bytes).await
}

/// Writes `command`, the bytes of a command, to the shard `target`
/// that `committee` keeps, signed by `signer` with the writes to it
/// that wait meanwhile, as the docs of [`batch`](super::batch) tell.
pub(super) async fn batched<R: Reach, T: Time>(
    (client, signer): (&Client<R, T>, &Signer),
    committee: &BTreeSet<NodeId>,
    target: &Shard,
    command: Vec<u8>,
) -> Option<Reply> {
    let shard = target.id();
    // From here on the signing, once this write's, goes on to the next
    // write however this one ends: `lead` gives it back when dropped.
    let (mine, lead) = match client.batching.join(shard, command, client.time.now()) {
        Joined::Lead(mine, lead) => (mine, lead),
        Joined::First(turn, taken) => match client.patient(shard, turn, taken).await? {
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
    let bound = (committee, client.time.now());
    let (flight, others) = client.batching.lead(&lead, bound, |others| {
        let lengths = std::iter::once(mine.len()).chain(others);
        oleaph_bft::SignedBatch::share(lengths).saturating_sub(1)
    });
    let commands = std::iter::once(mine)
        .chain(others.iter().map(|other| other.command().to_vec()))
        .collect();
    let calls = signer.sign_batch(target, commands, client.time.now());
    // Signed: the writes that came meanwhile sign theirs.
    drop(lead);
    let Some((submit, asks)) = calls else {
        for other in others {
            other.tell(None);
        }
        return None;
    };
    let mut replies = client
        .settle_each(committee, shard, submit, asks)
        .await
        .into_iter();
    let reply = replies.next().flatten();
    // The writes that queued meanwhile go in the next batch.
    flight.land(client.time.now());
    for (other, told) in others.into_iter().zip(replies) {
        other.tell(told);
    }
    reply
}
