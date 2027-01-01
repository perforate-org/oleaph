//! Copies of what keys hold, and when they go.

use super::*;
use crate::{Copies, Value};

type Kept = Copies<Arc<World>>;

const SPACE: SpaceId = SpaceId::DEFAULT;

/// Runs `does` with copies of what is in a new world, where word comes of what
/// changes if `hearing` says so.
fn kept(hearing: Hearing, does: impl AsyncFnOnce(&World, &Kept)) {
    follower(Hearing::Looks, async |follower| {
        let copies = Copies::new(Arc::clone(&follower.world), 1 << 20).unwrap();
        let does = pin!(does(&follower.world, &copies));
        if hearing == Hearing::Looks {
            return does.await;
        }
        match select(does, pin!(copies.listen())).await {
            Either::Left(((), _)) => {}
            Either::Right(_) => panic!("nobody listens"),
        }
    });
}

fn held(text: &str) -> Arc<[u8]> {
    text.as_bytes().into()
}

async fn get(copies: &Kept, key: &str) -> Value {
    copies.get(SPACE, key.as_bytes()).await.unwrap()
}

fn copy(copies: &Kept, key: &str) -> Option<Value> {
    copies.copy(SPACE, key.as_bytes())
}

#[test]
fn a_copy_is_there_until_somebody_writes_the_key() {
    kept(Hearing::Listens, async |world, copies| {
        world.put("a", "1").await;
        assert_eq!(copy(copies, "a"), None, "nobody read it");
        assert_eq!(get(copies, "a").await, Some(held("1")));
        assert_eq!(get(copies, "b").await, None);
        world.pause(secs(40)).await;
        assert_eq!(copy(copies, "a"), Some(Some(held("1"))));
        assert_eq!(copy(copies, "b"), Some(None), "that it holds nothing");
        world.put("a", "2").await;
        world.put("b", "3").await;
        world.pause(secs(1)).await;
        assert_eq!(copy(copies, "a"), None);
        assert_eq!(copy(copies, "b"), None);
        assert_eq!(get(copies, "a").await, Some(held("2")));
        assert_eq!(copy(copies, "a"), Some(Some(held("2"))), "a copy again");
    });
}

#[test]
fn a_copy_is_read_in_one_round_that_all_share() {
    kept(Hearing::Looks, async |world, copies| {
        world.put("a", "1").await;
        let before = world.asked();
        let both = join(get(copies, "a"), get(copies, "a")).await;
        assert_eq!(both, (Some(held("1")), Some(held("1"))));
        assert_eq!(world.asked() - before, 1);
        assert_eq!(get(copies, "a").await, Some(held("1")));
        assert_eq!(world.asked() - before, 1, "of the copy");
    });
}

#[test]
fn whoever_wrote_reads_what_they_wrote() {
    kept(Hearing::Looks, async |world, copies| {
        world.put("a", "1").await;
        world.put("b", "1").await;
        let _copies = join(get(copies, "a"), get(copies, "b")).await;
        world.put("a", "2").await;
        copies.forget(SPACE, ["a"]);
        assert_eq!(get(copies, "a").await, Some(held("2")));
        assert_eq!(
            copy(copies, "b"),
            Some(Some(held("1"))),
            "nobody wrote that"
        );
    });
}

#[test]
fn no_copy_outlasts_twenty_seconds_without_word() {
    kept(Hearing::Looks, async |world, copies| {
        let _nothing = get(copies, "a").await;
        world.pause(secs(19)).await;
        assert_eq!(copy(copies, "a"), Some(None));
        world.pause(secs(2)).await;
        assert_eq!(copy(copies, "a"), None);
    });
    kept(Hearing::Listens, async |world, copies| {
        let _nothing = get(copies, "a").await;
        *world.leader.lock() = Leader::IsSilent;
        world.pause(secs(20)).await;
        assert_eq!(copy(copies, "a"), None);
    });
}

#[test]
fn a_value_that_runs_out_is_no_copy_from_then_on() {
    kept(Hearing::Looks, async |world, copies| {
        let until = Lifetime::Until(world.now().after(secs(5)));
        world
            .write(WriteBatch::new().put_for("a", "1", until))
            .await;
        assert_eq!(get(copies, "a").await, Some(held("1")));
        world.pause(secs(3)).await;
        assert_eq!(copy(copies, "a"), Some(Some(held("1"))));
        world.pause(secs(2)).await;
        assert_eq!(copy(copies, "a"), None);
        assert_eq!(get(copies, "a").await, None);
    });
}

#[test]
fn what_fails_is_asked_again() {
    kept(Hearing::Looks, async |world, copies| {
        world.put("a", "1").await;
        *world.leader.lock() = Leader::IsSilent;
        assert!(copies.get(SPACE, b"a").await.is_err());
        *world.leader.lock() = Leader::Answers;
        assert_eq!(get(copies, "a").await, Some(held("1")));
    });
}
