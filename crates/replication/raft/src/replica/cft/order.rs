//! What a shard's log holds for its machine, as `oleaph-cft` commands.
//!
//! ```text
//! order = 0 | moment u64 | command   a client's command
//!       | 1 | split                  a split of the shard
//!       | 2 | node u64 | peer        where a member is reached
//!       | 3 | shard                  the shard a new log begins, empty
//! ```

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::Shard;

use crate::proposal::{Body, Proposal};
use crate::types::{NodeId, Peer};

const PROPOSAL_COMMAND: u8 = 0;
const PROPOSAL_SPLIT: u8 = 1;
const MEET: u8 = 2;
const BEGIN: u8 = 3;

/// One command of a shard's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Order {
    /// A client's proposal: a command for the keys, or a split.
    Proposal(Proposal),
    /// A member is reached at a peer. A leader orders it before the
    /// change that brings the member in, so every replica of the change
    /// can reach it.
    Meet(NodeId, Peer),
    /// The shard the log begins, holding no key yet: the first order after
    /// a new namespace's shard was founded.
    Begin(Shard),
}

impl Order {
    /// Its encoding, as the log holds it.
    ///
    /// # Errors
    ///
    /// When a key of the shard's span is too long for its prefix.
    pub(crate) fn encode(&self) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Proposal(proposal) => {
                let tag = match proposal.body() {
                    Body::Command(..) => PROPOSAL_COMMAND,
                    Body::Split(..) => PROPOSAL_SPLIT,
                };
                out.push(tag);
                proposal.body().put(&mut out);
            }
            Self::Meet(id, peer) => {
                out.push(MEET);
                out.extend_from_slice(&id.get().to_le_bytes());
                peer.encode(&mut out);
            }
            Self::Begin(shard) => {
                out.push(BEGIN);
                shard.encode(&mut out)?;
            }
        }
        Ok(out)
    }

    /// Reads what [`Order::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` hold no order.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let (&tag, rest) = bytes.split_first().ok_or(DecodeError::Truncated)?;
        let mut reader = Reader::new(rest);
        let order = match tag {
            PROPOSAL_COMMAND => Self::Proposal(Proposal::decode_command(&mut reader)?),
            PROPOSAL_SPLIT => return Proposal::decode_split(rest.to_vec()).map(Self::Proposal),
            MEET => {
                let id = NodeId::new(reader.read()?);
                Self::Meet(id, Peer::decode(&mut reader)?)
            }
            BEGIN => Self::Begin(Shard::decode(&mut reader)?),
            _ => return Err(DecodeError::Invalid),
        };
        reader.finish()?;
        Ok(order)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId, Split};
    use oleaph_storage::{Command, Deadline, WriteBatch};

    use super::Order;
    use crate::proposal::Proposal;
    use crate::types::NodeId;
    use crate::types::testing::peer;

    fn orders() -> Vec<Order> {
        let command = Command::Kv(WriteBatch::new().put("k", "v"));
        vec![
            Order::Proposal(Proposal::new(command, Deadline::new(7)).unwrap()),
            Order::Proposal(
                Proposal::split(Split::new("m", ShardId::new(2), Epoch::ZERO)).unwrap(),
            ),
            Order::Meet(NodeId::new(3), peer(3)),
            Order::Begin(Shard::whole(NamespaceId::new(4), ShardId::new(5))),
        ]
    }

    #[test]
    fn every_order_reads_back_as_written() {
        for order in orders() {
            let bytes = order.encode().unwrap();
            assert_eq!(Order::decode(&bytes), Ok(order), "{bytes:?}");
        }
    }

    #[test]
    fn an_order_with_bytes_missing_or_left_over_is_refused() {
        assert_eq!(Order::decode(&[]), Err(DecodeError::Truncated), "nothing");
        assert_eq!(
            Order::decode(&[9]),
            Err(DecodeError::Invalid),
            "no such tag"
        );
        for order in orders() {
            let mut bytes = order.encode().unwrap();
            bytes.push(0);
            assert!(Order::decode(&bytes).is_err(), "one byte too many");
            bytes.truncate(bytes.len().saturating_sub(2));
            assert!(Order::decode(&bytes).is_err(), "one byte short");
        }
    }
}
