//! Removing values whose lifetimes have ended.
//!
//! Reads hide a value past its deadline already; reaping frees the room
//! it takes. The leader of each shard this node holds looks at a stretch
//! of the shard's keys now and then, from where it stopped, and proposes
//! [`Op::Reap`] for those it finds expired. A reap removes a key only if
//! its value has expired at the moment it applies, so one proposed on a
//! state the leader read a little earlier removes nothing it should not.
//!
//! The same round sweeps what is left of the spans of keys a shard gave to
//! another, or that never came: values nothing reads any more.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_net::Store;
use oleaph_shard::{ShardId, ShardStateOn};
use oleaph_storage::{
    Answer, AnyMedium, Command, Deadline, Expired, Hand, Keys, Op, Outcome, Script,
};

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
    /// It sweeps a little of what is left of keys that went to other shards
    /// too.
    pub async fn next(&mut self, store: &Store) -> usize {
        let mut reaped = 0_usize;
        for replica in store.replicas() {
            if replica.duty() != Duty::Mine {
                continue;
            }
            // A sweep that did not apply is made again on the next round.
            let littered = replica.read_local(|state| state.kv().moving().is_littered());
            if littered.is_ok_and(|littered| littered) {
                drop(replica.propose(Command::Hand(Hand::Sweep)).await);
            }
            let shard = replica.shard().id();
            let from = self.from.remove(&shard).unwrap_or_default();
            // A shard whose keys could not be read is looked at again on
            // the next round, from the start.
            let now = Deadline::of(SystemTime::now());
            let Ok((expired, next)) = replica.read_local(|state| expired(state, &from, now)) else {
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

/// The keys of the shard past their deadline at `now`, among the next
/// [`LOOKED`] that `state` keeps from `from` on, and where to go on. Those
/// the shard does not hold are swept, not reaped.
fn expired(
    state: &ShardStateOn<AnyMedium>,
    from: &[u8],
    now: Deadline,
) -> Result<Expired, <AnyMedium as Keys>::Error> {
    let held = state.shard().keys();
    let (mut expired, next) = state.kv().expired(from, LOOKED, now)?;
    expired.retain(|key| held.contains(key));
    Ok((expired, next))
}

#[cfg(test)]
mod tests {
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId, ShardStateOn};
    use oleaph_storage::{
        AnyMedium, Command, Deadline, End, KvStateOn, Lifetime, Outcome, Span, Version, WriteBatch,
    };

    use super::expired;

    /// A shard of the keys before `m`, whose state keeps `a` and, on its way
    /// between two shards, `z`.
    fn state() -> ShardStateOn<AnyMedium> {
        let mut kv = KvStateOn::<AnyMedium>::default();
        let batch = ["a", "z"].iter().fold(WriteBatch::new(), |batch, key| {
            batch.put_for(*key, "1", Lifetime::Until(Deadline::from_millis(5)))
        });
        let applied = kv.apply(Version::new(1), Command::Kv(batch));
        assert!(matches!(applied, Ok(Outcome::Committed(_))), "{applied:?}");
        let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
        let shard = Shard::new(NamespaceId::DEFAULT, ShardId::FIRST, span, Epoch::new(1));
        ShardStateOn::new(shard, kv)
    }

    #[test]
    fn only_keys_the_shard_holds_are_reaped() {
        let (state, now) = (state(), Deadline::from_millis(6));
        assert_eq!(
            expired(&state, &[], now).unwrap(),
            (vec![b"a".to_vec()], None)
        );
        let early = expired(&state, &[], Deadline::from_millis(4)).unwrap();
        assert_eq!(early, (Vec::new(), None), "in time");
    }
}
