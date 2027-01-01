//! What may be wrong with a node.

use std::fmt;
use std::time::Duration;

use oleaph_consensus::NodeId;
use oleaph_logs::Level;
use oleaph_shard::ShardId;

/// Something that is wrong for as long as it lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Trouble {
    /// Nobody leads the shard.
    Leaderless(ShardId),
    /// The replica of the shard is behind the others.
    Behind(ShardId),
    /// It has another state than the others.
    Astray(ShardId),
    /// No majority of the shard's replicas has the same state.
    Divided(ShardId),
    /// It stopped by itself.
    Broken(ShardId),
    /// The disk is nearly full.
    Short,
    /// It is about to be.
    Scarce,
    /// A write to the disk takes long.
    Slow,
    /// The node does not answer.
    Silent(NodeId),
    /// The clock of the node is not this one's.
    Apart(NodeId),
}

impl Trouble {
    /// How long it has to last before anyone is told: what passes by itself
    /// is none.
    pub(super) const fn patience(self) -> Duration {
        Duration::from_secs(match self {
            Self::Astray(_)
            | Self::Divided(_)
            | Self::Broken(_)
            | Self::Short
            | Self::Scarce
            | Self::Slow => 0,
            Self::Leaderless(_) => 3,
            Self::Behind(_) => 10,
            Self::Silent(_) | Self::Apart(_) => 20,
        })
    }

    /// How much it matters.
    pub(super) const fn level(self) -> Level {
        match self {
            Self::Astray(_) | Self::Divided(_) | Self::Broken(_) | Self::Scarce => Level::Error,
            Self::Leaderless(_)
            | Self::Behind(_)
            | Self::Short
            | Self::Slow
            | Self::Silent(_)
            | Self::Apart(_) => Level::Warn,
        }
    }
}

/// What is said once it is over.
impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Leaderless(shard) => write!(f, "{shard} has a leader again"),
            Self::Behind(shard) => {
                write!(f, "the replica of {shard} caught up with its committee")
            }
            Self::Astray(shard) => {
                write!(
                    f,
                    "the state of {shard} is the one its committee signs again"
                )
            }
            Self::Divided(shard) => {
                write!(f, "most replicas of {shard} hold the same state again")
            }
            Self::Broken(shard) => write!(f, "the replica of {shard} runs again"),
            Self::Short => f.write_str("the disk has room again"),
            Self::Scarce => f.write_str("the disk is no longer about to be full"),
            Self::Slow => f.write_str("the disk writes as fast as before again"),
            Self::Silent(node) => write!(f, "{node} answers again"),
            Self::Apart(node) => write!(f, "the clock of {node} agrees with this node's again"),
        }
    }
}
