//! When a client last numbered a vertex as others did.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use oleaph_storage::{Abort, Settling};

use crate::shards::Shards;

/// How long the calls of a client spread their vertices after one of them
/// met another's.
const SPREAD: Duration = Duration::from_secs(1);

/// When a call of a client was last outrun by another.
///
/// Of the calls that number a vertex of the same partition at the same
/// moment one goes on, and the others run again. While none does so, their
/// vertices share a few partitions, as their edges take the least memory
/// there; and for a while after, they are spread over more from the first,
/// so that not every call runs twice.
#[derive(Debug, Default)]
pub struct Meets {
    /// Until when vertices are spread, in nanoseconds of the clock that
    /// coordinators share.
    until: AtomicU64,
}

/// Where the vertices go that the first run of a call of `shards` adds.
pub(crate) fn first(shards: &impl Shards) -> Settling {
    let until = shards
        .meets()
        .map_or(0, |meets| meets.until.load(Ordering::Relaxed));
    if shards.now().nanos() < until {
        Settling::Apart
    } else {
        Settling::Beside
    }
}

/// Notes that a call of `shards` was outrun by another.
pub(crate) fn note(shards: &impl Shards) {
    if let Some(meets) = shards.meets() {
        let until = shards.now().after(SPREAD).nanos();
        meets.until.store(until, Ordering::Relaxed);
    }
}

/// Where they go when the call, whose vertices went as `settling` says, runs
/// again, as `abort` refused it.
pub(crate) fn after(shards: &impl Shards, settling: Settling, abort: &Abort) -> Settling {
    let next = settling.after(abort);
    if next == Settling::Around {
        note(shards);
    }
    next
}

#[cfg(test)]
mod tests {
    use oleaph_shard::{Shard, ShardId, SpaceId};
    use oleaph_storage::{Deadline, TxnId};
    use parking_lot::Mutex;

    use super::*;
    use crate::remote::{Call, Reply};

    /// Shards of a client whose clock is set by hand.
    struct Clocked(Mutex<Deadline>, Meets);

    impl Shards for Clocked {
        fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
            None
        }

        fn assurance(&self, _space: SpaceId) -> Option<oleaph_meta::Assurance> {
            None
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
            None
        }

        fn now(&self) -> Deadline {
            *self.0.lock()
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }

        fn meets(&self) -> Option<&Meets> {
            Some(&self.1)
        }
    }

    #[test]
    fn vertices_are_spread_for_a_while_after_a_call_was_outrun() {
        let shards = Clocked(Mutex::new(Deadline::from_millis(5000)), Meets::default());
        let at = |millis| {
            *shards.0.lock() = Deadline::from_millis(millis);
            first(&shards)
        };
        assert_eq!(at(5000), Settling::Beside, "none was");
        let other = after(&shards, Settling::Beside, &Abort::Reinstalled);
        assert_eq!((other, at(5000)), (Settling::Beside, Settling::Beside));
        let again = after(&shards, Settling::Beside, &Abort::Redrawn);
        assert_eq!(again, Settling::Around, "the one outrun");
        assert_eq!(at(5999), Settling::Apart, "those after it");
        assert_eq!(at(6000), Settling::Beside, "none met since");
    }
}
