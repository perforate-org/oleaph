//! What a replica is told as it starts.

use oleaph_consensus::NodeId;

/// How long a follower waits for its leader before it stands for
/// election: a time drawn anew each wait between `min` and `max`
/// milliseconds, so that two followers seldom stand at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patience {
    min: u64,
    max: u64,
}

impl Patience {
    /// Between `min` and `max` milliseconds; `max` below `min` counts as
    /// `min`.
    #[must_use]
    pub fn new(min: u64, max: u64) -> Self {
        Self {
            min,
            max: max.max(min),
        }
    }

    /// The most milliseconds it waits.
    pub(super) const fn most(self) -> u64 {
        self.max
    }
}

/// What a replica draws its waits from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Waits(u64);

impl Waits {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    /// The next wait, in milliseconds, as long as `patience` lets it be.
    pub(super) fn draw(&mut self, patience: Patience) -> u64 {
        self.0 = xorshift(self.0);
        let spread = patience.max.saturating_sub(patience.min).saturating_add(1);
        patience
            .min
            .saturating_add(self.0.checked_rem(spread).unwrap_or(0))
    }
}

/// Marsaglia's xorshift64 with shifts 13, 7 and 17: enough to spread the
/// replicas' waits apart. `x` must not be 0, which maps to itself.
pub(super) const fn xorshift(mut x: u64) -> u64 {
    x ^= x.wrapping_shl(13);
    x ^= x.wrapping_shr(7);
    x ^= x.wrapping_shl(17);
    x
}

/// How much of its log a leader sends a follower at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Flow {
    piece: usize,
    window: usize,
}

impl Flow {
    /// What every leader keeps to.
    pub(crate) const USUAL: Self = Self {
        piece: 512 << 10,
        window: 16 << 20,
    };

    /// `piece` bytes in one append, and `window` under way.
    #[cfg(test)]
    pub(crate) const fn new(piece: usize, window: usize) -> Self {
        Self { piece, window }
    }

    /// The most a leader sends in one append, in bytes, unless one entry
    /// alone takes more, and the most it has under way to a follower it does
    /// not know to take what it is sent. The transport gives up on what it
    /// cannot hand over in time, and heartbeats wait behind what goes before
    /// them.
    pub(crate) const fn piece(self) -> usize {
        self.piece
    }

    /// The most a leader has under way to a follower that takes what it is
    /// sent, in bytes. The rest of its log goes as the follower answers: one
    /// that is away, or slow, gets no more than this ahead.
    pub(crate) const fn window(self) -> usize {
        self.window
    }
}

/// What a replica needs to know to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    me: NodeId,
    patience: Patience,
    heartbeat: u64,
    seed: u64,
    flow: Flow,
}

impl Config {
    /// The replica `me` of a shard, which waits as `patience` says for
    /// its leader and, as a leader, sends a heartbeat every `heartbeat`
    /// milliseconds. `seed` draws its waits: a simulation that gives each
    /// replica its own seed runs the same way each time. Its members are
    /// those its log names: one replica founds a new shard
    /// ([`Core::found`](super::Core::found)), and every other one takes them from a leader.
    #[must_use]
    pub const fn new(me: NodeId, patience: Patience, heartbeat: u64, seed: u64) -> Self {
        Self {
            me,
            patience,
            heartbeat,
            seed,
            flow: Flow::USUAL,
        }
    }

    /// The same, whose leader sends as `flow` says.
    #[cfg(test)]
    pub(super) const fn flowing(mut self, flow: Flow) -> Self {
        self.flow = flow;
        self
    }

    /// How much of its log it sends a follower at once.
    pub(super) const fn flow(&self) -> Flow {
        self.flow
    }

    /// The replica.
    pub(super) const fn me(&self) -> NodeId {
        self.me
    }

    /// How long it waits for its leader.
    pub(super) const fn patience(&self) -> Patience {
        self.patience
    }

    /// The milliseconds between a leader's heartbeats.
    pub(super) const fn heartbeat(&self) -> u64 {
        self.heartbeat
    }

    /// How long a candidate that cannot win waits before it asks again. A
    /// heartbeat gives a winner the time to be heard from, and the draw
    /// keeps those that split the votes from doing so again.
    pub(super) const fn again(&self) -> Patience {
        Patience {
            min: self.heartbeat,
            max: self.heartbeat.saturating_mul(2),
        }
    }

    /// What draws its waits.
    pub(super) const fn seed(&self) -> u64 {
        self.seed
    }

    /// How often a driver tells the core the time: twice a heartbeat, so
    /// that a leader's heartbeat is never more than half a heartbeat late.
    #[must_use]
    pub fn pulse(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.heartbeat.div_ceil(2).max(1))
    }

    /// How long a witness holds a record of a write its log does not hold
    /// before it tells the leader, which drops it: four times the most
    /// patience, long after its writer gave up on it.
    pub(super) const fn unheard(&self) -> u64 {
        self.patience.max.saturating_mul(4)
    }

    /// How long a replica knows of no leader before it answers the
    /// proposals it has not settled: 32 times the most patience, long
    /// after an election that has a quorum to elect anyone.
    pub(super) const fn forsaken(&self) -> u64 {
        self.patience.max.saturating_mul(32)
    }

    /// How long after a stamp a leader may count on the follower that
    /// echoed it to vote for nobody else: the least patience, less a
    /// heartbeat, since either core may read its clock up to a pulse late,
    /// and an eighth for clocks that run at different rates.
    pub(super) const fn lease(&self) -> u64 {
        let min = self.patience.min;
        // An eighth.
        min.saturating_sub(self.heartbeat).saturating_sub(min >> 3)
    }
}
