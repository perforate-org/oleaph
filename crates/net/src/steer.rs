//! What one node asks another about the shards it leads, which the meta
//! shard's leader asks to balance their leaders across nodes: how busy
//! they are and where each would split evenly, to hand one's lead to
//! another node, to split one so that a half can move, and to change one's
//! members; and to start the first shard of a new space. And how the other
//! fares, which a node asks to show it to its operators, and the meta
//! shard's leader to know where replicas fit.

use oleaph_levels::Course;
use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::{Duty, Peer, Replicated as _};
use oleaph_raft::NodeId;
use oleaph_raft::Rate;
use oleaph_shard::{Shard, ShardId};

use crate::Replica;

const BUSY: u8 = 1;
const LEAD: u8 = 2;
const SPLIT: u8 = 3;
const LOOK: u8 = 4;
const CHANGE: u8 = 5;
const FOUND: u8 = 6;

const LEARN: u8 = 1;
const VOTE: u8 = 2;
const REPLACE: u8 = 3;
const LEAVE: u8 = 4;

const LEADING: u8 = 1;
const LED: u8 = 2;
const FAILED: u8 = 3;
const HALVED: u8 = 4;
const SEEN: u8 = 5;
const CHANGED: u8 = 6;
const FOUNDED: u8 = 7;

const UNEVEN: u8 = 0;
const EVEN: u8 = 1;

/// What a node asks another.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Steer {
    /// How busy each shard is that it leads: a [`Steered::Leading`].
    Busy,
    /// Hand its lead of a shard to a node: a [`Steered::Led`] once the
    /// node leads.
    Lead(ShardId, NodeId),
    /// Split a shard it leads at a key, the keys from it on going to a new
    /// shard: a [`Steered::Halved`] once the split applied.
    Split(ShardId, Vec<u8>, ShardId),
    /// How the node fares: a [`Steered::Seen`].
    Look,
    /// Change the members of a shard it leads: a [`Steered::Changed`] once
    /// the change committed.
    Change(ShardId, Change),
    /// Start the first shard of a new space: a [`Steered::Founded`] once it
    /// holds it, or if it did already.
    Found(Founding),
}

/// A shard of a new space, and its first voters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Founding {
    shard: Shard,
    voters: BTreeMap<NodeId, Peer>,
    course: Course,
}

impl Founding {
    /// `shard`, on `voters`, where the region's shards are on `course`.
    #[must_use]
    pub const fn new(shard: Shard, voters: BTreeMap<NodeId, Peer>, course: Course) -> Self {
        Self {
            shard,
            voters,
            course,
        }
    }

    /// The voter that starts the shard, which the others take it from: always
    /// the same, so that starting it again changes nothing. `None` without
    /// voters.
    #[must_use]
    pub fn founder(&self) -> Option<(NodeId, &Peer)> {
        let (node, peer) = self.voters.first_key_value()?;
        Some((*node, peer))
    }

    /// The shard, its voters and the course it begins on.
    pub(crate) fn into_parts(self) -> (Shard, BTreeMap<NodeId, Peer>, Course) {
        (self.shard, self.voters, self.course)
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.shard.encode(out)?;
        let count = u32::try_from(self.voters.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (node, peer) in &self.voters {
            out.extend_from_slice(&node.get().to_le_bytes());
            peer.encode(out);
        }
        self.course.encode(out);
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = Shard::decode(reader)?;
        let mut voters = BTreeMap::new();
        for _ in 0..reader.read::<u32>()? {
            let node = NodeId::new(reader.read()?);
            let _twice: Option<Peer> = voters.insert(node, Peer::decode(reader)?);
        }
        let course = Course::decode(reader)?;
        Ok(Self::new(shard, voters, course))
    }
}

/// A change to the members of a shard.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Change {
    /// A node, reached so, holds a replica that does not vote.
    Learn(NodeId, Peer),
    /// A learner votes, once it caught up.
    Vote(NodeId),
    /// The learner `by`, once it caught up, votes in place of `gone`, which
    /// holds the shard no more.
    Replace {
        /// The voter that leaves.
        gone: NodeId,
        /// The learner that votes.
        by: NodeId,
    },
    /// A node holds the shard no more.
    Leave(NodeId),
}

impl Change {
    /// Makes it on `replica`, which leads its shard.
    ///
    /// # Errors
    ///
    /// When `replica` does not lead, a learner that is to vote did not catch
    /// up yet, or another change is under way.
    pub async fn make(&self, replica: &Replica) -> oleaph_raft::Result<u64> {
        match self {
            Self::Learn(node, peer) => replica.add_learner(*node, peer.clone()).await,
            Self::Vote(node) => replica.promote(*node).await,
            Self::Replace { gone, by } => replica.replace(*gone, *by).await,
            Self::Leave(node) => replica.remove(*node).await,
        }
    }

    /// Appends its tag and its nodes.
    fn encode(&self, out: &mut Vec<u8>) {
        let (tag, node) = match self {
            Self::Learn(node, _) => (LEARN, node),
            Self::Vote(node) => (VOTE, node),
            Self::Replace { gone, .. } => (REPLACE, gone),
            Self::Leave(node) => (LEAVE, node),
        };
        out.push(tag);
        out.extend_from_slice(&node.get().to_le_bytes());
        match self {
            Self::Learn(_, peer) => peer.encode(out),
            Self::Replace { by, .. } => out.extend_from_slice(&by.get().to_le_bytes()),
            Self::Vote(_) | Self::Leave(_) => {}
        }
    }

    /// Reads what [`Change::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read::<u8>()?;
        let node = NodeId::new(reader.read()?);
        Ok(match tag {
            LEARN => Self::Learn(node, Peer::decode(reader)?),
            VOTE => Self::Vote(node),
            REPLACE => Self::Replace {
                gone: node,
                by: NodeId::new(reader.read()?),
            },
            LEAVE => Self::Leave(node),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

/// What a node answers a [`Steer`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Steered {
    /// The shards it leads, but the meta shard, and how busy each is.
    Leading(Vec<Leading>),
    /// The node it handed the lead to leads.
    Led,
    /// The shard split.
    Halved,
    /// The shard's members changed.
    Changed,
    /// It holds the new space's shard.
    Founded,
    /// How the node fares, as [`Telling`](crate::Telling) says it.
    Seen(Vec<u8>),
    /// It could not do what it was asked.
    Failed(String),
}

/// A shard a node leads, how busy it is, and where it would split so
/// that its requests fall about evenly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leading {
    shard: ShardId,
    rate: Rate,
    even: Option<Vec<u8>>,
}

impl Leading {
    /// `shard`, as busy as `rate`, whose requests a split at `even` would
    /// halve, if any.
    #[must_use]
    pub const fn new(shard: ShardId, rate: Rate, even: Option<Vec<u8>>) -> Self {
        Self { shard, rate, even }
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// How busy it is.
    #[must_use]
    pub const fn rate(&self) -> Rate {
        self.rate
    }

    /// Where a split would halve its requests, if anywhere.
    #[must_use]
    pub fn even(&self) -> Option<&[u8]> {
        self.even.as_deref()
    }

    /// Appends `shard u64 | reads u64 | writes u64 | bytes u64`, then
    /// `0`, or `1` and the key of an even split.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let rate = self.rate;
        for number in [self.shard.get(), rate.reads(), rate.writes(), rate.bytes()] {
            out.extend_from_slice(&number.to_le_bytes());
        }
        if let Some(at) = &self.even {
            out.push(EVEN);
            put_bytes(out, at)
        } else {
            out.push(UNEVEN);
            Ok(())
        }
    }

    /// Reads what [`Leading::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = ShardId::new(reader.read()?);
        let rate = Rate::new(reader.read()?, reader.read()?, reader.read()?);
        let even = match reader.read::<u8>()? {
            UNEVEN => None,
            EVEN => Some(reader.bytes()?.to_vec()),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(shard, rate, even))
    }
}

/// The shards of `replicas` that their node leads, but the meta shard,
/// how busy each is, and where each would split evenly.
#[must_use]
pub fn leading(replicas: Vec<Arc<Replica>>) -> Vec<Leading> {
    replicas
        .into_iter()
        .filter(|replica| replica.shard_id() != ShardId::META && replica.duty() == Duty::Mine)
        .map(|replica| {
            let busy = replica.busy();
            let even = busy.even(replica.shard().keys()).map(<[u8]>::to_vec);
            Leading::new(replica.shard_id(), busy.rate(), even)
        })
        .collect()
}

impl Steer {
    /// Encodes it.
    ///
    /// # Errors
    ///
    /// When a split's key is too long to encode.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        match self {
            Self::Busy => Ok(vec![BUSY]),
            Self::Look => Ok(vec![LOOK]),
            Self::Lead(shard, to) => {
                let mut out = vec![LEAD];
                out.extend_from_slice(&shard.get().to_le_bytes());
                out.extend_from_slice(&to.get().to_le_bytes());
                Ok(out)
            }
            Self::Split(shard, at, right) => {
                let mut out = vec![SPLIT];
                out.extend_from_slice(&shard.get().to_le_bytes());
                put_bytes(&mut out, at)?;
                out.extend_from_slice(&right.get().to_le_bytes());
                Ok(out)
            }
            Self::Change(shard, change) => {
                let mut out = vec![CHANGE];
                out.extend_from_slice(&shard.get().to_le_bytes());
                change.encode(&mut out);
                Ok(out)
            }
            Self::Found(founding) => {
                let mut out = vec![FOUND];
                founding.encode(&mut out)?;
                Ok(out)
            }
        }
    }

    /// Decodes what [`Steer::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When `bytes` is not something it wrote.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let steer = match reader.read::<u8>()? {
            BUSY => Self::Busy,
            LOOK => Self::Look,
            LEAD => Self::Lead(ShardId::new(reader.read()?), NodeId::new(reader.read()?)),
            SPLIT => {
                let shard = ShardId::new(reader.read()?);
                let at = reader.bytes()?.to_vec();
                Self::Split(shard, at, ShardId::new(reader.read()?))
            }
            CHANGE => Self::Change(ShardId::new(reader.read()?), Change::decode(&mut reader)?),
            FOUND => Self::Found(Founding::decode(&mut reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(steer)
    }
}

impl Steered {
    /// Encodes it.
    ///
    /// # Errors
    ///
    /// When a failure's text is too long to encode.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Leading(leading) => {
                out.push(LEADING);
                let count = u32::try_from(leading.len()).map_err(io::Error::other)?;
                out.extend_from_slice(&count.to_le_bytes());
                for led in leading {
                    led.encode(&mut out)?;
                }
            }
            Self::Led => out.push(LED),
            Self::Halved => out.push(HALVED),
            Self::Changed => out.push(CHANGED),
            Self::Founded => out.push(FOUNDED),
            Self::Seen(told) => {
                out.push(SEEN);
                put_bytes(&mut out, told)?;
            }
            Self::Failed(why) => {
                out.push(FAILED);
                put_bytes(&mut out, why.as_bytes())?;
            }
        }
        Ok(out)
    }

    /// Decodes what [`Steered::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When `bytes` is not something it wrote.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let steered = match reader.read::<u8>()? {
            LEADING => {
                let count = reader.read::<u32>()?;
                let mut leading = Vec::new();
                for _ in 0..count {
                    leading.push(Leading::decode(&mut reader)?);
                }
                Self::Leading(leading)
            }
            LED => Self::Led,
            HALVED => Self::Halved,
            CHANGED => Self::Changed,
            FOUNDED => Self::Founded,
            SEEN => Self::Seen(reader.bytes()?.to_vec()),
            FAILED => Self::Failed(String::from_utf8_lossy(reader.bytes()?).into_owned()),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(steered)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_consensus::Peer;
    use oleaph_crypto::NodeSecret;
    use oleaph_levels::{Course, Release, Step};
    use oleaph_raft::NodeId;
    use oleaph_raft::Rate;
    use oleaph_shard::{Shard, ShardId, SpaceId};

    use super::{Change, Founding, Leading, Steer, Steered};

    #[test]
    fn steers_and_answers_decode_as_they_were() {
        let key = NodeSecret::from_seed([4; 32]).transport_key();
        let peer = Peer::new(([10, 0, 0, 4], 7000).into(), key);
        let founding = Founding::new(
            Shard::whole(SpaceId::new(3), ShardId::new(8)),
            [2, 4].map(|id| (NodeId::new(id), peer.clone())).into(),
            Course::first(Release::OURS).then(Step::Raise).unwrap(),
        );
        assert_eq!(founding.founder(), Some((NodeId::new(2), &peer)));
        let change = |change| Steer::Change(ShardId::new(7), change);
        for steer in [
            Steer::Busy,
            Steer::Look,
            Steer::Lead(ShardId::new(7), NodeId::new(3)),
            Steer::Split(ShardId::new(7), b"m".to_vec(), ShardId::new(9)),
            change(Change::Learn(NodeId::new(4), peer)),
            change(Change::Vote(NodeId::new(4))),
            change(Change::Replace {
                gone: NodeId::new(1),
                by: NodeId::new(4),
            }),
            change(Change::Leave(NodeId::new(1))),
            Steer::Found(founding),
        ] {
            assert_eq!(Steer::decode(&steer.encode().unwrap()), Ok(steer));
        }
        let leading = vec![
            Leading::new(ShardId::new(1), Rate::new(10, 20, 30), Some(b"k".to_vec())),
            Leading::new(ShardId::new(4), Rate::default(), None),
        ];
        for steered in [
            Steered::Leading(leading),
            Steered::Leading(Vec::new()),
            Steered::Seen(b"well".to_vec()),
            Steered::Led,
            Steered::Halved,
            Steered::Changed,
            Steered::Founded,
            Steered::Failed("not the leader".to_owned()),
        ] {
            assert_eq!(Steered::decode(&steered.encode().unwrap()), Ok(steered));
        }
        assert_eq!(Steer::decode(&[9]), Err(DecodeError::Tag(9)));
        let mut odd = vec![5];
        odd.extend_from_slice(&[0; 8]);
        odd.push(9);
        odd.extend_from_slice(&[0; 8]);
        assert_eq!(Steer::decode(&odd), Err(DecodeError::Tag(9)), "no change");
        assert_eq!(Steered::decode(&[9]), Err(DecodeError::Tag(9)));
        assert!(Steer::decode(&[1, 0]).is_err(), "trailing bytes");
        let mut unknown = vec![1, 1, 0, 0, 0];
        unknown.extend_from_slice(&[0; 32]);
        unknown.push(2);
        assert_eq!(Steered::decode(&unknown), Err(DecodeError::Tag(2)));
    }
}
