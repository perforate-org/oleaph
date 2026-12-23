//! Sending what the shards apply to the cluster's archive: see
//! [`oleaph_raft::Archive`].
//!
//! Every so often, on tasks of its own, each node has the shards it leads
//! that applied nothing since the last round apply a tick, so that the
//! archive covers the time that passed, then sends what they applied.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_net::{Replica, Store};
use oleaph_raft::{Archive, Broken, Deadline, Sent};
use oleaph_shard::ShardId;
use oleaph_storage::Command;
use tokio::task::{JoinError, JoinHandle, JoinSet};

/// How often a node sends.
pub const EVERY: Duration = Duration::from_secs(10);

/// How many bytes of what it applied each replica keeps to be sent.
pub const KEPT: u64 = 64 << 20;

/// A node's rounds, one at a time.
#[derive(Debug)]
pub struct Archiving {
    archive: Archive,
    /// How far each shard was after the last round.
    seen: BTreeMap<ShardId, Option<u64>>,
    round: Option<JoinHandle<Result<Sent, Broken>>>,
    health: Health,
}

/// How the last round went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Health {
    Sending,
    Failing,
}

/// What a look at the rounds found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Looked {
    /// The last round is still going on.
    Busy,
    /// It ended, and another began: with what the console should say, when
    /// rounds began to fail, or to succeed again.
    Began(Option<String>),
}

impl Archiving {
    /// Rounds that send to `archive`.
    #[must_use]
    pub const fn new(archive: Archive) -> Self {
        Self {
            archive,
            seen: BTreeMap::new(),
            round: None,
            health: Health::Sending,
        }
    }

    /// Begins a round of what `store` holds, unless one is going on.
    pub async fn next(&mut self, store: &Store) -> Looked {
        if self
            .round
            .as_ref()
            .is_some_and(|round| !round.is_finished())
        {
            return Looked::Busy;
        }
        let said = match self.round.take() {
            Some(round) => self.heard(round.await),
            None => None,
        };
        let replicas = store.replicas();
        let idle = self.idle(&replicas);
        let (archive, node) = (self.archive.clone(), store.id());
        self.round = Some(tokio::spawn(async move {
            ticked(idle).await;
            let round = move || {
                let now = Deadline::of(SystemTime::now());
                archive.round(node, &replicas, now)
            };
            tokio::task::spawn_blocking(round)
                .await
                .map_err(std::io::Error::other)?
        }));
        Looked::Began(said)
    }

    /// Those of `replicas` that lead and applied nothing since the last
    /// time.
    fn idle(&mut self, replicas: &[Arc<Replica>]) -> Vec<Arc<Replica>> {
        let before = std::mem::take(&mut self.seen);
        let mut idle = Vec::new();
        for replica in replicas {
            let shard = replica.shard_id();
            let applied = replica.status().applied();
            let still = before.get(&shard).is_none_or(|before| applied <= *before);
            let next = if replica.duty() == Duty::Mine && still {
                idle.push(Arc::clone(replica));
                // Its tick is an entry too: it is idle again if nothing but
                // that came until the next time.
                applied.map(|applied| applied.saturating_add(1))
            } else {
                applied
            };
            let _before = self.seen.insert(shard, next);
        }
        idle
    }

    /// Notes how a round `ended`: what to say of it.
    fn heard(&mut self, ended: Result<Result<Sent, Broken>, JoinError>) -> Option<String> {
        let failure = match ended {
            Ok(Ok(_)) => None,
            Ok(Err(error)) => Some(error.to_string()),
            Err(error) => Some(error.to_string()),
        };
        let before = std::mem::replace(
            &mut self.health,
            failure
                .as_ref()
                .map_or(Health::Sending, |_| Health::Failing),
        );
        match (before, failure) {
            (Health::Sending, Some(failure)) => Some(format!("archive: {failure}")),
            (Health::Failing, None) => Some("archive: sending again".to_owned()),
            (Health::Sending, None) | (Health::Failing, Some(_)) => None,
        }
    }
}

/// Has each of `idle` apply a tick. One that cannot is no leader any more,
/// or ticks on the next round.
async fn ticked(idle: Vec<Arc<Replica>>) {
    let mut ticks = JoinSet::new();
    for replica in idle {
        let _ticking = ticks.spawn(async move {
            drop(replica.propose(Command::Tick).await);
        });
    }
    let _done = ticks.join_all().await;
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;

    use oleaph_raft::{Archive, Broken, Sent};

    use super::Archiving;

    #[test]
    fn a_failure_is_told_once_and_so_is_its_end() {
        let mut archiving = Archiving::new(Archive::new(PathBuf::new()));
        let failed = || Ok(Err(Broken::Io(io::Error::other("full"))));
        assert_eq!(
            archiving.heard(Ok(Ok(Sent::default()))),
            None,
            "as it should"
        );
        let told = archiving.heard(failed()).unwrap();
        assert!(told.contains("full"), "{told}");
        assert_eq!(archiving.heard(failed()), None, "still");
        let again = archiving.heard(Ok(Ok(Sent::default())));
        assert_eq!(again.as_deref(), Some("archive: sending again"));
        assert_eq!(archiving.heard(Ok(Ok(Sent::default()))), None);
    }
}
