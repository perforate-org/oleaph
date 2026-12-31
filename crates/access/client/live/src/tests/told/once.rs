//! What was read once, and whether it is still so.

use futures_util::future::join_all;

use super::*;
use crate::{Once, Rest};

/// Reads what a question of the others asks.
struct Reading(Ask);

impl Once<Arc<World>> for Reading {
    type Found = Option<String>;

    async fn read(&self, shards: &Listening<'_, Arc<World>>) -> Option<String> {
        let found = Arc::<Asked>::default().answer(&self.0, shards).await;
        found.ok().map(|found| found.answer)
    }
}

impl Follower {
    /// What `ask` finds, and what that rests on.
    async fn once(&self, ask: Ask) -> (Option<String>, Option<Rest>) {
        self.keeper.once(&Reading(ask)).await
    }

    async fn remains(&self, rest: &Rest) -> bool {
        self.keeper.remains(rest).await
    }
}

#[test]
fn what_was_read_remains_until_that_changes() {
    for hearing in [Hearing::Listens, Hearing::Looks] {
        follower(hearing, async |follower| {
            follower.world.put("a", "1").await;
            let (found, rest) = follower.once(Ask::Value("a")).await;
            assert_eq!(found.as_deref(), Some(r#"Some(Ok("1"))"#));
            let rest = rest.expect("it is watched");
            assert!(follower.remains(&rest).await);
            follower.world.put("b", "1").await;
            assert!(follower.remains(&rest).await, "it read nothing of that");
            follower.world.put("a", "2").await;
            assert!(!follower.remains(&rest).await);
            follower.world.put("a", "1").await;
            assert!(!follower.remains(&rest).await, "it was another meanwhile");
        });
    }
}

#[test]
fn what_expires_does_not_remain() {
    follower(Hearing::Listens, async |follower| {
        let end = Lifetime::Until(follower.world.now().after(secs(3)));
        let batch = WriteBatch::new().put_for("a", "1", end);
        follower.world.write(batch).await;
        let (_, rest) = follower.once(Ask::Value("a")).await;
        let rest = rest.expect("it is watched");
        assert!(follower.remains(&rest).await);
        SimRuntime::sleep(secs(3)).await;
        assert!(!follower.remains(&rest).await);
    });
}

#[test]
fn what_nobody_watches_is_not_known_to_remain() {
    follower(Hearing::Listens, async |follower| {
        let (found, rest) = follower.once(Ask::Beside).await;
        assert!(found.is_some() && rest.is_none(), "{rest:?}");
    });
}

#[test]
fn those_who_ask_together_whether_it_remains_have_the_leader_asked_once() {
    follower(Hearing::Listens, async |follower| {
        let (_, rest) = follower.once(Ask::Value("a")).await;
        let rest = rest.expect("it is watched");
        let before = follower.world.hurried();
        let remain = join_all((0..50).map(|_| follower.remains(&rest))).await;
        assert!(remain.into_iter().all(|remains| remains));
        assert_eq!(follower.world.hurried(), before.saturating_add(1));
    });
}

#[test]
fn what_no_leader_tells_of_is_not_taken_to_remain() {
    follower(Hearing::Listens, async |follower| {
        let (_, rest) = follower.once(Ask::Value("a")).await;
        let rest = rest.expect("it is watched");
        *follower.world.leader.lock() = Leader::IsSilent;
        assert!(!follower.remains(&rest).await);
        *follower.world.leader.lock() = Leader::Answers;
        assert!(follower.remains(&rest).await, "it was only out of reach");
    });
}
