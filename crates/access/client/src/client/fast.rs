//! The writes a client sends on the fast path: numbered, so that each
//! replica that witnesses one tells it from the client's others.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_consensus::{FastId, GivenUp, NodeId};
use parking_lot::Mutex;

use crate::shards::{Ended, Witnesses};

/// The writes a client sent on the fast path.
#[derive(Debug)]
pub(super) struct Fasts {
    /// The gateway each goes from: no other client's.
    gateway: u64,
    /// The number of the last one.
    last: AtomicU64,
    /// Those the client gave up on, by number, that no write of it that
    /// applied since named.
    given_up: Mutex<BTreeSet<u64>>,
}

impl Fasts {
    /// Of a client that sent none yet, each to go from `gateway`.
    pub(super) const fn of(gateway: u64) -> Self {
        Self {
            gateway,
            last: AtomicU64::new(0),
            given_up: Mutex::new(BTreeSet::new()),
        }
    }

    /// The next one, which `replicas` witness: it names those given up on.
    pub(super) fn next(&self, replicas: BTreeSet<NodeId>) -> Witnesses {
        let seq = self.last.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let given_up = {
            let mut given_up = self.given_up.lock();
            // A shard holds what lies a window below this write once it applied.
            given_up.retain(|&gave_up| gave_up.saturating_add(FastId::WINDOW) > seq);
            given_up.iter().copied().collect::<GivenUp>()
        };
        Witnesses::new(FastId::new(self.gateway, seq), replicas).giving_up(given_up)
    }

    /// Names a write given up on in every write after, until one of them
    /// applied.
    pub(super) fn finished(&self, write: &Witnesses, end: Ended) {
        let mut given_up = self.given_up.lock();
        match end {
            Ended::GaveUp => drop(given_up.insert(write.id().seq())),
            Ended::Applied => {
                for seq in write.given_up().clone() {
                    let _named = given_up.remove(&seq);
                }
            }
        }
    }
}
