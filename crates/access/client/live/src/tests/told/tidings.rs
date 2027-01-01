//! Word of the first change of what somebody minds.

use std::sync::Weak;

use oleaph_client::Mind;
use oleaph_storage::{End, Span};
use tokio::sync::Notify;

use super::*;
use crate::{Hears, Minded, Tidings};

type Told = Tidings<Arc<World>>;

/// Runs `does` where word comes of what changes in a new world.
fn told(does: impl AsyncFnOnce(&World, &Told)) {
    follower(Hearing::Looks, async |follower| {
        let tidings = Tidings::new(Arc::clone(&follower.world)).unwrap();
        let does = pin!(does(&follower.world, &tidings));
        match select(does, pin!(tidings.listen())).await {
            Either::Left(((), _)) => {}
            Either::Right(_) => panic!("nobody listens"),
        }
    });
}

/// Minds the keys that begin with `key`, each of `ends` for as long as it
/// lives.
async fn mind(tidings: &Told, key: &str, ends: &[&str]) -> Option<(Arc<Notify>, Minded)> {
    let past = Vec::from(format!("{key}\u{7f}"));
    let span = Span::new(key, End::Before(past)).unwrap();
    let ends = ends.iter().map(|end| Vec::from(*end)).collect();
    let bell = Arc::new(Notify::new());
    let hears: Weak<dyn Hears> = Arc::<Notify>::downgrade(&bell);
    let minded = tidings.mind(SpaceId::DEFAULT, Mind::new(span, ends), hears);
    Some((bell, minded.await?))
}

/// How long it took until it was told, if it was within a minute.
async fn heard(world: &World, bell: &Notify) -> Option<Duration> {
    let begun = world.now();
    let rang = SimRuntime::timeout(PATIENCE, bell.notified()).await;
    rang.ok().map(|()| world.now().since(begun))
}

#[test]
fn the_first_change_is_told_and_no_other() {
    told(async |world, tidings| {
        let (bell, _minded) = mind(tidings, "a", &[]).await.expect("minded");
        let (none, _kept) = mind(tidings, "b", &[]).await.expect("minded");
        world.put("a1", "1").await;
        let waited = heard(world, &bell).await.expect("told");
        assert!(waited < secs(1), "{waited:?}");
        world.put("a1", "2").await;
        assert_eq!(heard(world, &bell).await, None, "once");
        assert_eq!(heard(world, &none).await, None, "that did not change");
    });
}

#[test]
fn what_was_there_before_is_no_change() {
    told(async |world, tidings| {
        world.put("a", "1").await;
        let (bell, minded) = mind(tidings, "a", &[]).await.expect("minded");
        assert_eq!(heard(world, &bell).await, None);
        drop(minded);
        world.put("a", "2").await;
        assert_eq!(heard(world, &bell).await, None, "nobody minds it");
    });
}

#[test]
fn what_runs_out_is_told_of_though_nobody_writes() {
    told(async |world, tidings| {
        let until = |after| Lifetime::Until(world.now().after(secs(after)));
        let batch = WriteBatch::new().put_for("a", "1", until(9));
        world.write(batch.put_for("b", "1", until(4))).await;
        let (last, _a) = mind(tidings, "a", &["a"]).await.expect("minded");
        let (first, _both) = mind(tidings, "b", &["a", "b"]).await.expect("minded");
        let (never, _none) = mind(tidings, "a", &[]).await.expect("minded");
        let (nobody, minded) = mind(tidings, "b", &["b"]).await.expect("minded");
        drop(minded);
        let waited = heard(world, &first).await.expect("told");
        assert!((secs(3)..secs(5)).contains(&waited), "{waited:?}");
        let longer = heard(world, &last).await.expect("told");
        assert!((secs(4)..secs(6)).contains(&longer), "{longer:?}");
        assert_eq!(heard(world, &never).await, None, "nobody asked for its end");
        assert_eq!(heard(world, &nobody).await, None, "nobody minds it");
    });
}

#[test]
fn the_end_of_the_first_that_is_minded_is_told_in_time() {
    told(async |world, tidings| {
        // Whoever listens knows of no end yet.
        world.pause(secs(1)).await;
        let batch =
            WriteBatch::new().put_for("a", "1", Lifetime::Until(world.now().after(secs(4))));
        world.write(batch).await;
        let (bell, _minded) = mind(tidings, "a", &["a"]).await.expect("minded");
        let waited = heard(world, &bell).await.expect("told");
        assert!((secs(3)..secs(5)).contains(&waited), "{waited:?}");
    });
}

#[test]
fn whoever_does_not_answer_minds_nothing() {
    told(async |world, tidings| {
        let (bell, _minded) = mind(tidings, "a", &[]).await.expect("minded");
        *world.leader.lock() = Leader::IsSilent;
        assert!(mind(tidings, "b", &[]).await.is_none());
        let waited = heard(world, &bell).await;
        assert!(waited.is_some(), "it may have changed since");
    });
}
