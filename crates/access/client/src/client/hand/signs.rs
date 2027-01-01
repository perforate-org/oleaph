//! Which writes to Byzantine fault tolerant shards a client signs.
//!
//! A write no one signed goes to one node, which writes it in its own name.
//! That one node could change it, make up what became of it, or stop with
//! it, so a client trusts none with a write but the node it runs in. A
//! signed write goes to as many members as must agree, and means the same
//! whoever carries it.

use std::collections::BTreeSet;

use oleaph_bft::Grounds;
use oleaph_consensus::NodeId;
use oleaph_storage::Command;

use crate::proved;
use crate::remote::Call;
use crate::signed::Signer;

/// The writes a client signs.
#[derive(Debug)]
pub(in crate::client) enum Signs {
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
    pub(in crate::client) const fn all(&self) -> Option<&Signer> {
        if let Self::All(signer) = self {
            Some(signer)
        } else {
            None
        }
    }

    /// Who a client in the node `beside` signs a write to the shard that
    /// `committee` keeps as, if it signs it.
    pub(in crate::client) fn to(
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

/// The command that `call` proposes, and what it is grounded on: `None` for a
/// call that proposes nothing.
pub(in crate::client) fn proposed(call: Call) -> Option<(Command, Option<Grounds>)> {
    match call {
        Call::Propose(command) => Some((command, None)),
        Call::Grounded(command, proofs) => {
            let proofs: Option<Vec<_>> = proofs.iter().map(|bytes| proved::decode(bytes)).collect();
            Some((*command, Some(Grounds::new(proofs?)?)))
        }
        Call::Begin
        | Call::Get { .. }
        | Call::Latest(..)
        | Call::Stored(_)
        | Call::LatestRange(_)
        | Call::LatestRanking(_)
        | Call::LatestIndexing(_)
        | Call::LatestSlice(..)
        | Call::LatestGraph(_)
        | Call::AsOf(_)
        | Call::Moving(_)
        | Call::History(_)
        | Call::Fate(_)
        | Call::Locked(_)
        | Call::Search(_)
        | Call::Words(_)
        | Call::Route(_)
        | Call::Procedures
        | Call::Query(_)
        | Call::Face(_)
        | Call::Editions(_)
        | Call::Rollout(_)
        | Call::Live(_)
        | Call::Readiness(_)
        | Call::Parting(_)
        | Call::Publish(_)
        | Call::Hearing(_)
        | Call::Within(..)
        | Call::Run(_)
        | Call::Rehearse(_)
        | Call::Share(_)
        | Call::Hold(_)
        | Call::Await { .. }
        | Call::Scan { .. }
        | Call::Submit(_)
        | Call::Status { .. }
        | Call::Watch { .. }
        | Call::Certified(_)
        | Call::Txn(..)
        | Call::Deliver(..)
        | Call::Listed(..)
        | Call::Mails(_)
        | Call::Successions(_)
        | Call::Reshaped
        | Call::Parcel { .. }
        | Call::Digests(_)
        | Call::Accept { .. }
        | Call::Witness { .. } => None,
    }
}
