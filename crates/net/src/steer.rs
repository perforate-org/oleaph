//! What one node asks another about the shards it leads, which the meta
//! shard's leader asks to balance their leaders across nodes: how busy
//! they are, and to hand one's lead to another node.

use std::io;
use std::sync::Arc;
use std::time::Instant;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::{Duty, Replicated as _};
use oleaph_raft::NodeId;
use oleaph_shard::{Rate, ShardId};

use crate::Replica;

const BUSY: u8 = 1;
const LEAD: u8 = 2;

const LEADING: u8 = 1;
const LED: u8 = 2;
const FAILED: u8 = 3;

/// What a node asks another.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Steer {
    /// How busy each shard is that it leads: a [`Steered::Leading`].
    Busy,
    /// Hand its lead of a shard to a node: a [`Steered::Led`] once the
    /// node leads.
    Lead(ShardId, NodeId),
}

/// What a node answers a [`Steer`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Steered {
    /// The shards it leads, but the meta shard, and how busy each is.
    Leading(Vec<Leading>),
    /// The node it handed the lead to leads.
    Led,
    /// It could not do what it was asked.
    Failed(String),
}

/// A shard a node leads, and how busy it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Leading {
    shard: ShardId,
    rate: Rate,
}

impl Leading {
    /// `shard`, as busy as `rate`.
    #[must_use]
    pub const fn new(shard: ShardId, rate: Rate) -> Self {
        Self { shard, rate }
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

    /// Appends `shard u64 | reads u64 | writes u64 | bytes u64`.
    fn encode(&self, out: &mut Vec<u8>) {
        let rate = self.rate;
        for number in [self.shard.get(), rate.reads(), rate.writes(), rate.bytes()] {
            out.extend_from_slice(&number.to_le_bytes());
        }
    }

    /// Reads what [`Leading::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = ShardId::new(reader.read()?);
        let rate = Rate::new(reader.read()?, reader.read()?, reader.read()?);
        Ok(Self::new(shard, rate))
    }
}

/// The shards of `replicas` that their node leads, but the meta shard,
/// and how busy each was at `now`.
#[must_use]
pub fn leading(replicas: Vec<Arc<Replica>>, now: Instant) -> Vec<Leading> {
    replicas
        .into_iter()
        .filter(|replica| replica.shard_id() != ShardId::META && replica.duty() == Duty::Mine)
        .map(|replica| Leading::new(replica.shard_id(), replica.busy(now).rate()))
        .collect()
}

impl Steer {
    /// Encodes it.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Busy => vec![BUSY],
            Self::Lead(shard, to) => {
                let mut out = vec![LEAD];
                out.extend_from_slice(&shard.get().to_le_bytes());
                out.extend_from_slice(&to.get().to_le_bytes());
                out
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
            LEAD => Self::Lead(ShardId::new(reader.read()?), NodeId::new(reader.read()?)),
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
                    led.encode(&mut out);
                }
            }
            Self::Led => out.push(LED),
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
    use oleaph_raft::NodeId;
    use oleaph_shard::{Rate, ShardId};

    use super::{Leading, Steer, Steered};

    #[test]
    fn steers_and_answers_decode_as_they_were() {
        for steer in [Steer::Busy, Steer::Lead(ShardId::new(7), NodeId::new(3))] {
            assert_eq!(Steer::decode(&steer.encode()), Ok(steer));
        }
        let leading = vec![
            Leading::new(ShardId::new(1), Rate::new(10, 20, 30)),
            Leading::new(ShardId::new(4), Rate::default()),
        ];
        for steered in [
            Steered::Leading(leading),
            Steered::Leading(Vec::new()),
            Steered::Led,
            Steered::Failed("not the leader".to_owned()),
        ] {
            assert_eq!(Steered::decode(&steered.encode().unwrap()), Ok(steered));
        }
        assert_eq!(Steer::decode(&[9]), Err(DecodeError::Tag(9)));
        assert_eq!(Steered::decode(&[9]), Err(DecodeError::Tag(9)));
        assert!(Steer::decode(&[1, 0]).is_err(), "trailing bytes");
    }
}
