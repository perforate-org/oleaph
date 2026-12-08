//! Flushes: a span of a crash fault tolerant namespace's keys written into
//! another crash fault tolerant namespace, a round at a time. A round
//! skips the parcels the round before wrote and that did not change since;
//! as the flow says, it carries the keys deleted where they came from, or
//! evicts the keys it wrote from there.
#![expect(
    clippy::expect_used,
    reason = "test code: a failure should panic with context"
)]

use std::time::Duration;

use oleaph_client::{Coordinator, Round, flush};
use oleaph_meta::{After, Deletes, Flow, Flushed, Flushing, NamespaceName, Pick};
use oleaph_raft::openraft::{AsyncRuntime as _, Instant as _};
use oleaph_shard::NamespaceId;
use oleaph_sim::{Cluster, Faults, Outcome};
use oleaph_storage::{Deadline, End, KeyValue, Lifetime, Span, WriteBatch};
use openraft_rt_sim::{SimInstant, SimRuntime};

/// The span flushed: every key from `a` up to `n`.
fn span() -> Span {
    Span::new("a", End::Before(b"n".to_vec())).expect("a span")
}

/// The keys and values of `span` in `namespace` now, as a transaction
/// reads them.
async fn held(cluster: &Cluster, namespace: NamespaceId) -> Vec<KeyValue> {
    let mut txn = Coordinator::new(cluster).begin(namespace);
    txn.scan_in(namespace, &span()).await.expect("scanned")
}

/// `entries` as keys and values.
fn entries(entries: &[(&str, &str)]) -> Vec<KeyValue> {
    entries
        .iter()
        .map(|(key, value)| (key.as_bytes().to_vec(), value.as_bytes().to_vec()))
        .collect()
}

/// A lifetime that ends a minute from now, on the simulation's clock.
fn in_a_minute() -> Lifetime {
    let elapsed = SimInstant::now().elapsed_since_start().as_millis();
    let now = u64::try_from(elapsed).expect("millis");
    Lifetime::Until(Deadline::new(now.saturating_add(60_000)))
}

/// Writes `batch` into the default namespace.
async fn write(cluster: &Cluster, batch: WriteBatch) {
    assert_eq!(cluster.write(batch).await, Outcome::Acked, "written");
}

/// Runs a round of a flush of [`span`] of the default namespace into
/// `into`, as `flow` says, after `flushed`.
async fn round(cluster: &Cluster, into: NamespaceId, flow: &Flow, flushed: Flushed) -> Round {
    let flushing = Flushing::new(
        0,
        (NamespaceName::default_name(), span()),
        flow.clone(),
        flushed,
    );
    flush(cluster, (NamespaceId::DEFAULT, into), &flushing)
        .await
        .expect("flushed")
}

#[test]
fn a_flush_writes_what_changed_and_carries_deletes() {
    SimRuntime::with_seed(51).block_on(async {
        let mut cluster = Cluster::start(51, 3, Faults::default())
            .await
            .expect("start");
        cluster.settle().await.expect("settle");
        let archive = "archive".parse().expect("a name");
        let into = cluster
            .create_namespace(&archive)
            .await
            .expect("created")
            .namespace();
        cluster.settle().await.expect("settle");
        write(
            &cluster,
            WriteBatch::new()
                .put("apple", "1")
                .put("banana", "2")
                .put("cherry", "3")
                .put("zebra", "outside"),
        )
        .await;
        // The span crosses two shards where the keys come from.
        assert_eq!(cluster.split(b"b").await, Outcome::Acked, "split");
        cluster.settle().await.expect("settle");
        assert_eq!(
            held(&cluster, NamespaceId::DEFAULT).await,
            entries(&[("apple", "1"), ("banana", "2"), ("cherry", "3")]),
            "read from both shards"
        );
        // A key there already that the span no longer holds.
        let stale = WriteBatch::new().put("date", "old");
        assert_eq!(cluster.write_in(into, stale).await, Outcome::Acked, "stale");
        let flow = Flow::new(archive).after(After::Keep(Deletes::Carry));

        let first = round(&cluster, into, &flow, Flushed::default()).await;
        assert!(first.written() > 0, "written: {first:?}");
        assert_eq!(first.unchanged(), 0, "none before");
        assert_eq!(first.aborted(), 0, "none in the way");
        assert_eq!(first.note().flushed().round(), 1, "the first round");
        let copied = entries(&[("apple", "1"), ("banana", "2"), ("cherry", "3")]);
        assert_eq!(
            held(&cluster, into).await,
            copied,
            "copied, the stale key gone"
        );

        let again = round(&cluster, into, &flow, first.note().flushed().clone()).await;
        assert_eq!(again.written(), 0, "nothing changed: {again:?}");
        assert_eq!(again.unchanged(), first.written(), "each skipped");
        assert_eq!(again.note().flushed().round(), 2, "the next round");

        // A key that expires, carried with its deadline.
        let fig = WriteBatch::new()
            .delete("banana")
            .put_for("fig", "4", in_a_minute());
        write(&cluster, fig).await;
        let changed = round(&cluster, into, &flow, again.note().flushed().clone()).await;
        assert!(changed.written() > 0, "written: {changed:?}");
        assert_eq!(
            held(&cluster, into).await,
            entries(&[("apple", "1"), ("cherry", "3"), ("fig", "4")]),
            "the delete carried"
        );

        let whole = flow.clone().picking(Pick::Whole);
        let all = round(&cluster, into, &whole, changed.note().flushed().clone()).await;
        assert_eq!(all.unchanged(), 0, "every parcel written: {all:?}");
        assert_eq!(all.aborted(), 0, "not refused for what expires: {all:?}");

        // Left: a delete stays where the keys went.
        write(&cluster, WriteBatch::new().delete("apple")).await;
        let leave = Flow::new("archive".parse().expect("a name"));
        let _left = round(&cluster, into, &leave, Flushed::default()).await;
        assert_eq!(
            held(&cluster, into).await,
            entries(&[("apple", "1"), ("cherry", "3"), ("fig", "4")]),
            "the delete left"
        );
        SimRuntime::sleep(Duration::from_secs(61)).await;
        let later = WriteBatch::new().put("grape", "5");
        assert_eq!(cluster.write_in(into, later).await, Outcome::Acked, "later");
        assert_eq!(
            held(&cluster, into).await,
            entries(&[("apple", "1"), ("cherry", "3"), ("grape", "5")]),
            "expired there"
        );
        cluster.shutdown().await.expect("shutdown");
    });
}

#[test]
fn a_flush_that_evicts_moves_its_keys() {
    SimRuntime::with_seed(52).block_on(async {
        let mut cluster = Cluster::start(52, 3, Faults::default())
            .await
            .expect("start");
        cluster.settle().await.expect("settle");
        let archive: NamespaceName = "archive".parse().expect("a name");
        let into = cluster
            .create_namespace(&archive)
            .await
            .expect("created")
            .namespace();
        cluster.settle().await.expect("settle");
        write(
            &cluster,
            WriteBatch::new()
                .put("apple", "1")
                .put("banana", "2")
                .put("zebra", "outside"),
        )
        .await;
        let flow = Flow::new(archive).after(After::Evict);
        let first = round(&cluster, into, &flow, Flushed::default()).await;
        assert!(first.written() > 0, "written: {first:?}");
        let moved = entries(&[("apple", "1"), ("banana", "2")]);
        assert_eq!(held(&cluster, into).await, moved, "there");
        assert_eq!(
            held(&cluster, NamespaceId::DEFAULT).await,
            Vec::new(),
            "and no longer here"
        );
        // Written again with what it held before, it is evicted again: a
        // flush that evicts never skips a parcel.
        write(&cluster, WriteBatch::new().put("apple", "1")).await;
        let again = round(&cluster, into, &flow, first.note().flushed().clone()).await;
        assert_eq!(again.unchanged(), 0, "nothing skipped: {again:?}");
        assert_eq!(
            held(&cluster, NamespaceId::DEFAULT).await,
            Vec::new(),
            "evicted again"
        );
        // A key that expires stays, to expire where it is; one that
        // lasts beside it goes.
        let beside = WriteBatch::new()
            .put_for("cherry", "3", in_a_minute())
            .put("date", "4");
        write(&cluster, beside).await;
        let expiring = round(&cluster, into, &flow, Flushed::default()).await;
        assert_eq!(expiring.aborted(), 0, "not refused: {expiring:?}");
        let lasting = entries(&[("apple", "1"), ("banana", "2"), ("date", "4")]);
        assert_eq!(held(&cluster, into).await, lasting, "the lasting one moved");
        assert_eq!(
            held(&cluster, NamespaceId::DEFAULT).await,
            entries(&[("cherry", "3")]),
            "the expiring one stayed"
        );
        SimRuntime::sleep(Duration::from_secs(61)).await;
        write(&cluster, WriteBatch::new().put("zebra", "outside")).await;
        assert_eq!(
            held(&cluster, NamespaceId::DEFAULT).await,
            Vec::new(),
            "and expired"
        );
        cluster.settle().await.expect("settle");
        for (node, holdings) in cluster.states().expect("states") {
            assert_eq!(
                holdings.get(b"zebra").as_deref(),
                Some(b"outside".as_slice()),
                "{node}: outside the span"
            );
        }
        cluster.shutdown().await.expect("shutdown");
    });
}
