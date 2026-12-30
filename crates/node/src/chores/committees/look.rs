//! Looking at the keys that CI services sign their jobs' tokens with.
//!
//! A shard of a Byzantine fault tolerant space goes by those keys that a
//! quorum of its members saw on the service's list within a day
//! ([`oleaph_bft`]'s ledger counts them). This is a member's part: it reads the
//! list of each service whose jobs publish the shard's apps, and tells the
//! shard of a key it did not tell of lately. It does so in a task of its own,
//! as a service may take long to answer.

use std::time::Duration;

use oleaph_jobs::{Issuer, ServiceKey};
use oleaph_net::{BftReplica, Replicas};
use oleaph_publish::{Keys, Pages};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

/// How often a member looks whether there is something to tell. It asks a
/// service for its list far less often.
const EVERY: Duration = Duration::from_secs(5);

/// How long after a member told of a key it does so again, if it is still
/// listed: well before its word counts no more.
const AGAIN: Duration = Duration::from_secs(43_200);

/// The looks at the lists of services, which stop when this is dropped.
#[derive(Debug)]
pub struct Looks(JoinHandle<()>);

impl Looks {
    /// Starts looking at the lists in `pages`, for the shards of `replicas`.
    #[must_use]
    pub fn start(pages: impl Pages, replicas: Replicas) -> Self {
        Self(tokio::spawn(look(Keys::listed_in(pages), replicas)))
    }
}

impl Drop for Looks {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Looks for good.
async fn look<P: Pages>(keys: Keys<P>, replicas: Replicas) {
    let mut every = tokio::time::interval(EVERY);
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let _at = every.tick().await;
        for replica in replicas.all().into_values() {
            for issuer in replica.issuers() {
                // One that did not answer is asked again on a later look.
                let listed = keys.current(&issuer).await.unwrap_or_default();
                tell(&replica, &issuer, listed).await;
            }
        }
    }
}

/// Tells the shard of `replica` of each of the keys `listed` by `issuer` that
/// it is due to hear of.
async fn tell(replica: &BftReplica, issuer: &Issuer, listed: Vec<ServiceKey>) {
    for key in listed {
        if is_due(replica.since_saw(issuer, &key)) {
            // What the shard did not take it is told again.
            drop(replica.saw(issuer.clone(), key).await);
        }
    }
}

/// Whether a member tells of a key that it told of `since`, if it did.
fn is_due(since: Option<Duration>) -> bool {
    since.is_none_or(|since| since >= AGAIN)
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use tokio::sync::oneshot;
    use tokio::time::timeout;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_looks_end_with_what_keeps_them() {
        let (looks_on, ended) = oneshot::channel::<()>();
        let looks = Looks(tokio::spawn(async move {
            let _looks_on = looks_on;
            pending::<()>().await;
        }));
        drop(looks);
        assert!(matches!(timeout(EVERY, ended).await, Ok(Err(_))));
    }

    #[test]
    fn a_member_tells_of_a_key_well_before_its_word_ends() {
        assert!(is_due(None));
        assert!(!is_due(Some(Duration::from_secs(43_199))));
        assert!(is_due(Some(Duration::from_secs(43_200))));
    }
}
