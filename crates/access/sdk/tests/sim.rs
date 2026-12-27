//! Typed maps (`oleaph-sdk`) on a simulated cluster whose namespace is
//! split in two: batches that span the shards, ranges read across the
//! split, guarded writes whose conditions the shard checks, and a
//! counter Redis-style keys see.

#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use oleaph_client::Error as ClientError;
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sdk::{Batch, Change, Db, Error, Guarded, Map, Raw};
use oleaph_shard::NamespaceId;
use oleaph_sim::{Cluster, Faults, Outcome};
use oleaph_storage::{Abort, Bounds, Failure};
use openraft_rt_sim::SimRuntime;

fn scores() -> Map<(String, u32), i64> {
    Map::named(NamespaceId::DEFAULT, "scores")
}

fn player(name: &str, round: u32) -> (String, u32) {
    (name.to_owned(), round)
}

/// Whether `outcome` is a guarded batch refused because `failure` held.
fn refused<T>(outcome: &Result<T, Error>, failure: impl Fn(&Failure) -> bool) -> bool {
    matches!(
        outcome,
        Err(Error::Client(ClientError::Refused(Abort::Failed(held)))) if failure(held)
    )
}

/// Writes four scores over both shards, and reads them back by key and
/// by range.
async fn writes_and_reads(db: Db<'_, Cluster>, map: &Map<(String, u32), i64>) {
    let keys = [
        player("alice", 1),
        player("alice", 2),
        player("bob", 1),
        player("bob", 2),
    ];
    let batch = keys
        .iter()
        .zip(1..)
        .fold(Batch::new(), |batch, (key, score)| {
            batch.put(map, key, &score)
        });
    db.write(batch).await.unwrap();
    assert_eq!(
        db.get_all(map, &keys).await.unwrap(),
        vec![Some(1), Some(2), Some(3), Some(4)],
        "every score, on both shards"
    );
    assert_eq!(
        db.get(map, &player("carol", 1)).await.unwrap(),
        None,
        "absent"
    );

    let alice = db
        .range(map, player("alice", 0)..player("alice", u32::MAX))
        .await
        .unwrap();
    assert_eq!(
        alice,
        vec![(player("alice", 1), 1), (player("alice", 2), 2)],
        "one shard"
    );
    let all = db.range(map, ..).await.unwrap();
    assert_eq!(
        all.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>(),
        keys.to_vec(),
        "across the split, in order"
    );
    let both = db
        .range(map, player("alice", 2)..=player("bob", 1))
        .await
        .unwrap();
    assert_eq!(
        both,
        vec![(player("alice", 2), 2), (player("bob", 1), 3)],
        "inclusive ends"
    );
}

/// Writes whose conditions the shard checks: an insert of a taken key and
/// a spend past zero apply nothing.
async fn guarded(db: Db<'_, Cluster>, map: &Map<(String, u32), i64>) {
    let carol = player("carol", 1);
    let first = db.run(Guarded::new().insert(map, &carol, &10)).await;
    assert_eq!(first.unwrap(), Vec::<i64>::new(), "no sums");
    let again = db.run(Guarded::new().insert(map, &carol, &99)).await;
    assert!(
        refused(&again, |held| matches!(held, Failure::Taken(_))),
        "taken: {again:?}"
    );
    assert_eq!(
        db.get(map, &carol).await.unwrap(),
        Some(10),
        "the first insert stands"
    );

    let within = Bounds::new(0, i64::MAX).unwrap();
    let erin = player("erin", 1);
    let both = Guarded::new()
        .add_within(map, &carol, -10, within)
        .insert(map, &erin, &1)
        .add(map, &erin, 4);
    assert_eq!(db.run(both).await.unwrap(), [0, 5], "each sum, in order");
    let overspent = db
        .run(Guarded::new().add_within(map, &carol, -1, within))
        .await;
    assert!(
        refused(&overspent, |held| matches!(held, Failure::OutOfBounds(_))),
        "out of bounds: {overspent:?}"
    );
    assert_eq!(
        db.get(map, &carol).await.unwrap(),
        Some(0),
        "spent to zero, no further"
    );
}

/// A change that reads first, a removal, and a counter as Redis sees it.
async fn changes(db: Db<'_, Cluster>, map: &Map<(String, u32), i64>) {
    let doubled = db
        .change(map, &player("bob", 2), |held| {
            let next = held.unwrap_or(0).checked_mul(2).unwrap();
            (Change::Put(next), next)
        })
        .await
        .unwrap();
    assert_eq!(doubled, 8, "read, decided, written");
    db.write(Batch::new().remove(map, &player("bob", 2)))
        .await
        .unwrap();
    assert_eq!(
        db.get(map, &player("bob", 2)).await.unwrap(),
        None,
        "removed"
    );

    let raw: Map<Raw, i64> = Map::whole(NamespaceId::DEFAULT);
    let sums = db.run(Guarded::new().add(&raw, &Raw::new("hits"), 3)).await;
    assert_eq!(sums.unwrap(), [3], "from none");
    let hits: Map<Raw, String> = Map::whole(NamespaceId::DEFAULT);
    assert_eq!(
        db.get(&hits, &Raw::new("hits")).await.unwrap().as_deref(),
        Some("3"),
        "a counter in decimal, as Redis keeps it"
    );
}

/// A value looked at, then written to while it stands.
async fn looks(db: Db<'_, Cluster>, map: &Map<(String, u32), i64>) {
    let dave = player("dave", 1);
    let (held, nothing) = db.look(map, &dave).await.unwrap();
    assert_eq!(held, None, "nothing yet");
    let early = Guarded::new().put(map, &dave, &1);
    db.run_while(early, nothing.clone()).await.unwrap();
    let late = Guarded::new().put(map, &dave, &2);
    let outdated = db.run_while(late, nothing.clone()).await;
    let says = |error: &oleaph_client::Error| error.is_outdated();
    assert!(
        matches!(&outdated, Err(Error::Client(error)) if says(error)),
        "written since: {outdated:?}"
    );
    db.run_while(Guarded::new(), nothing).await.unwrap();
    let (first, _) = db.look(map, &dave).await.unwrap();
    assert_eq!(first, Some(1), "the first write stands");
}

#[test]
fn typed_maps_read_and_write_across_a_split() {
    SimRuntime::with_seed(5).block_on(async {
        let mut cluster = Cluster::start(5, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        // The second shard starts at bob's first round.
        let split_at = [&b"scores\x00\x01bob\x00\x01"[..], &1_u32.to_be_bytes()].concat();
        assert_eq!(cluster.split(&split_at).await, Outcome::Acked, "split");
        cluster.settle().await.unwrap();
        let db = Db::new(&cluster);
        let map = scores();
        writes_and_reads(db, &map).await;
        guarded(db, &map).await;
        changes(db, &map).await;
        looks(db, &map).await;
        cluster.shutdown().unwrap();
    });
}
