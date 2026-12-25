//! Waking the BFT shards whose apps asked for something that is due.
//!
//! The members of a BFT shard fire its apps' timers and deliver the
//! messages between them as they apply a height. A shard nobody writes to
//! makes no heights, so its members look at what its apps asked for, and
//! have it make one once something is due. One member is enough: the
//! others wait a little longer, each after the one before it in the
//! committee, and find nothing left to do unless the first is gone.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use oleaph_consensus::Replicated as _;
use oleaph_net::BftReplica;
use oleaph_shard::ShardId;
use oleaph_storage::{Command, Deadline};

use crate::charter::Committees;

/// How much longer each member waits than the one before it.
const APART: Duration = Duration::from_millis(500);

/// The shards this node is waking.
#[derive(Debug, Clone, Default)]
pub(super) struct Waking(Arc<Mutex<BTreeSet<ShardId>>>);

impl Waking {
    /// Starts waking each shard of `committees` that has something due
    /// and whose turn to wake it is this node's, unless it is waking it
    /// already.
    pub(super) fn look(&self, committees: &Committees) {
        let now = Deadline::of(SystemTime::now());
        for (shard, replica) in committees {
            let Some(due) = replica.errand() else {
                continue;
            };
            let committee = replica.vouchers();
            let place = committee
                .committee()
                .members()
                .position(|member| member == replica.node());
            let place = place.filter(|place| is_turn(due, now, *place));
            if self.begins(*shard, place) {
                drop(tokio::spawn(self.clone().wake(*shard, Arc::clone(replica))));
            }
        }
    }

    /// Marks `shard` as being woken if it is the turn of a member at some
    /// `place`: whether it was not already.
    fn begins(&self, shard: ShardId, place: Option<usize>) -> bool {
        if place.is_none() {
            return false;
        }
        let mut waking = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        waking.insert(shard)
    }

    /// Has `replica`, of `shard`, order a command: any makes a height,
    /// whether the shard takes it or not.
    async fn wake(self, shard: ShardId, replica: Arc<BftReplica>) {
        drop(replica.propose(Command::Tick).await);
        let mut waking = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let _woken = waking.remove(&shard);
    }
}

/// Whether it is the turn of the member at `place` in its committee to
/// wake its shard at `now`, which has had something to do since `due`.
fn is_turn(due: Deadline, now: Deadline, place: usize) -> bool {
    let place = u32::try_from(place).unwrap_or(u32::MAX);
    now >= due.after(APART.saturating_mul(place))
}

#[cfg(test)]
mod tests {
    use oleaph_shard::ShardId;
    use oleaph_storage::Deadline;

    use super::{Waking, is_turn};

    #[test]
    fn the_members_wake_a_shard_in_turn_once_something_is_due() {
        let turn = |now: u64, place| {
            is_turn(
                Deadline::from_millis(1000),
                Deadline::from_millis(now),
                place,
            )
        };
        assert!(!turn(999, 0), "not due");
        assert!(turn(1000, 0), "the first member at once");
        assert!(!turn(1499, 1), "the second waits for it");
        assert!(turn(1500, 1));
        assert!(!turn(1999, 2) && turn(2000, 2), "and the third for both");
    }

    #[test]
    fn a_shard_is_woken_once_at_a_time() {
        let waking = Waking::default();
        assert!(!waking.begins(ShardId::new(1), None), "another's turn");
        assert!(waking.begins(ShardId::new(1), Some(0)));
        assert!(!waking.begins(ShardId::new(1), Some(0)), "already");
        assert!(waking.begins(ShardId::new(2), Some(3)), "another");
    }
}
