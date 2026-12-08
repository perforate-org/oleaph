//! Removing values whose lifetimes have ended.
//!
//! Reads hide a value past its deadline already; reaping frees the room
//! it takes. The leader of each shard this node holds looks at a stretch
//! of the shard's keys now and then, from where it stopped, and proposes
//! [`Op::Reap`] for those it finds expired. A reap removes a key only if
//! its value has expired at the moment it applies, so one proposed on a
//! state the leader read a little earlier removes nothing it should not.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_net::Store;
use oleaph_shard::ShardId;
use oleaph_storage::{Answer, Command, Deadline, Op, Outcome, Script};

/// How often the node reaps.
pub const EVERY: Duration = Duration::from_secs(1);

/// How many keys of a shard one round looks at.
pub const LOOKED: usize = 1024;

/// Where reaping goes on in each shard.
#[derive(Debug, Default)]
pub struct Reaping {
    from: BTreeMap<ShardId, Vec<u8>>,
}

impl Reaping {
    /// Looks at the next [`LOOKED`] keys of each shard this node leads,
    /// and reaps those expired by this node's clock: how many it removed.
    pub async fn next(&mut self, store: &Store) -> usize {
        let mut reaped = 0_usize;
        for replica in store.replicas() {
            if replica.duty() != Duty::Mine {
                continue;
            }
            let shard = replica.shard().id();
            let from = self.from.remove(&shard).unwrap_or_default();
            // A shard whose keys could not be read is looked at again on
            // the next round, from the start.
            let now = Deadline::of(SystemTime::now());
            let Ok((expired, next)) =
                replica.read_local(|state| state.kv().expired(&from, LOOKED, now))
            else {
                continue;
            };
            if let Some(next) = next {
                let _old = self.from.insert(shard, next);
            }
            if expired.is_empty() {
                continue;
            }
            let script = expired
                .into_iter()
                .fold(Script::new(), |script, key| script.then(Op::Reap { key }));
            // A reap that did not apply is found again on the next pass.
            if let Ok(Outcome::Ran { answers, .. }) = replica.propose(Command::Script(script)).await
            {
                let removed = answers
                    .iter()
                    .filter(|answer| **answer == Answer::Integer(1))
                    .count();
                reaped = reaped.saturating_add(removed);
            }
        }
        reaped
    }
}
