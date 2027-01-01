//! What was read once, and whether it is still so.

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

/// What `ask` finds, and what that rests on.
async fn once(follower: &Follower, ask: Ask) -> (Option<String>, Option<Rest>) {
    follower.keeper.once(&Reading(ask)).await
}

#[test]
fn what_was_read_remains_until_that_changes() {
    for hearing in [Hearing::Listens, Hearing::Looks] {
        follower(hearing, async |follower| {
            follower.world.put("a", "1").await;
            let (found, rest) = once(follower, Ask::Value("a")).await;
            assert_eq!(found.as_deref(), Some(r#"Some(Ok("1"))"#));
            let rest = rest.expect("it is watched");
            assert!(follower.keeper.remains(&rest).await);
            follower.world.put("b", "1").await;
            assert!(
                follower.keeper.remains(&rest).await,
                "it read nothing of that"
            );
            follower.world.put("a", "2").await;
            assert!(!follower.keeper.remains(&rest).await);
            follower.world.put("a", "1").await;
            assert!(
                !follower.keeper.remains(&rest).await,
                "it was another meanwhile"
            );
        });
    }
}

#[test]
fn what_expires_does_not_remain() {
    follower(Hearing::Listens, async |follower| {
        let end = Lifetime::Until(follower.world.now().after(secs(3)));
        let batch = WriteBatch::new().put_for("a", "1", end);
        follower.world.write(batch).await;
        let (_, rest) = once(follower, Ask::Value("a")).await;
        let rest = rest.expect("it is watched");
        assert!(follower.keeper.remains(&rest).await);
        assert!(!rest.is_over(follower.keeper.now()));
        SimRuntime::sleep(secs(3)).await;
        assert!(
            rest.is_over(follower.keeper.now()),
            "nobody has to be asked"
        );
        assert!(!follower.keeper.remains(&rest).await);
    });
}

#[test]
fn what_is_told_to_have_changed_is_over() {
    follower(Hearing::Listens, async |follower| {
        let (_, rest) = once(follower, Ask::Value("a")).await;
        let rest = rest.expect("it is watched");
        assert!(!rest.is_over(follower.keeper.now()));
        follower.world.put("a", "1").await;
        SimRuntime::sleep(secs(1)).await;
        assert!(rest.is_over(follower.keeper.now()));
    });
}

#[test]
fn what_was_read_takes_room_by_the_length_of_its_keys() {
    follower(Hearing::Listens, async |follower| {
        let (_, short) = once(follower, Ask::Value("a")).await;
        let (_, long) = once(follower, Ask::Value("another")).await;
        let [short, long] = [short, long].map(|rest| rest.expect("it is watched").size());
        assert!(short > 512, "{short}");
        assert_eq!(long, short + 6);
    });
}

#[test]
fn what_nobody_watches_is_not_known_to_remain() {
    follower(Hearing::Listens, async |follower| {
        let (found, rest) = once(follower, Ask::Beside).await;
        assert!(found.is_some() && rest.is_none(), "{rest:?}");
    });
}

#[test]
fn what_no_leader_tells_of_is_not_taken_to_remain() {
    follower(Hearing::Listens, async |follower| {
        let (_, rest) = once(follower, Ask::Value("a")).await;
        let rest = rest.expect("it is watched");
        *follower.world.leader.lock() = Leader::IsSilent;
        assert!(!follower.keeper.remains(&rest).await);
        *follower.world.leader.lock() = Leader::Answers;
        assert!(
            follower.keeper.remains(&rest).await,
            "it was only out of reach"
        );
    });
}
