//! Spaces: each a key space of its own, made on the meta shard's
//! voters with a first shard of its own, and kept apart from the default
//! space through crashes; and spaces a charter names, which take
//! the ids the charter fixes only where the meta shard never handed them
//! out; transactions across spaces; and how durably each space's
//! replicas keep its writes.

use oleaph_client::{Coordinator, Transacted};
use oleaph_meta::{Assurance, Created, Durability, Keeping, Period, Space, SpaceName};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_sim::{Cluster, Faults, Outcome};
use oleaph_storage::WriteBatch;
use openraft_rt_sim::SimRuntime;

//= docs/cluster.md#spaces
//# The same key, such as `user/1`, is different data in another space.
#[test]
fn a_space_holds_its_own_keys_on_every_voter() {
    SimRuntime::with_seed(31).block_on(async {
        let mut cluster = Cluster::start(31, 3, Faults::default()).expect("start");
        cluster.settle().await.expect("settle");
        let payments: SpaceName = "payments".parse().expect("a name");
        let first = cluster.create_space(&payments).await.expect("created");
        let id = first.space();
        assert_ne!(id, SpaceId::DEFAULT, "a space of its own");
        assert_eq!(first.id(), ShardId::new(2), "the next shard id");
        assert_eq!(
            cluster.create_space(&payments).await,
            None,
            "the name is taken"
        );
        let default = SpaceName::default_name();
        assert_eq!(
            cluster.create_space(&default).await,
            None,
            "so is the default's"
        );
        cluster.settle().await.expect("settle");
        let put = |value: &str| WriteBatch::new().put("k", value.to_owned());
        assert_eq!(
            cluster.write_in(id, put("paid")).await,
            Outcome::Acked,
            "in"
        );
        assert_eq!(cluster.write(put("plain")).await, Outcome::Acked, "default");
        let registry = cluster.registry().await.expect("a meta leader");
        let recorded = registry.space(&payments).expect("recorded");
        assert_eq!(recorded.id(), id, "by name");
        assert_eq!(recorded.assurance(), Assurance::Cft, "crash fault tolerant");
        let leader = cluster.leader().expect("a leader");
        cluster.crash(leader).expect("crash");
        assert_eq!(
            cluster.write_in(id, put("again")).await,
            Outcome::Acked,
            "survives"
        );
        cluster.settle().await.expect("settle");
        for (node, holdings) in cluster.states().unwrap() {
            let state = holdings.shard(first.id()).expect("every voter holds it");
            assert_eq!(state.shard().space(), id, "{node}: its space");
            assert_eq!(
                holdings.get_in(id, b"k").as_deref(),
                Some(b"again".as_slice()),
                "{node}: in"
            );
            assert_eq!(
                holdings.get(b"k").as_deref(),
                Some(b"plain".as_slice()),
                "{node}: apart"
            );
        }
        cluster.shutdown().expect("shutdown");
    });
}

//= docs/bft.md#start-a-committee
//# The ids of the shard and of the space must be new to the meta shard
#[test]
fn a_chartered_space_takes_only_ids_never_handed_out() {
    SimRuntime::with_seed(32).block_on(async {
        let mut cluster = Cluster::start(32, 3, Faults::default()).expect("start");
        cluster.settle().await.expect("settle");
        let name = |name: &str| -> SpaceName { name.parse().expect("a name") };
        let sp = SpaceId::new;
        let charter = |called: SpaceName, space: u32, shard: u64| {
            let cluster = &cluster;
            async move {
                cluster
                    .charter_space(&called, sp(space), ShardId::new(shard))
                    .await
                    .expect("a meta leader")
            }
        };
        let ledger = Shard::whole(sp(7), ShardId::new(40));
        assert_eq!(
            charter(name("ledger"), 7, 40).await,
            Created::Founded(ledger.clone()),
            "recorded"
        );
        assert_eq!(
            charter(name("ledger"), 7, 40).await,
            Created::Founded(ledger.clone()),
            "again, as the first time"
        );
        let chartered = Space::new(sp(7), Assurance::Bft);
        assert_eq!(
            charter(name("ledger"), 9, 50).await,
            Created::Taken(chartered),
            "the name is taken"
        );
        assert_eq!(
            charter(SpaceName::default_name(), 9, 50).await,
            Created::Taken(Space::founding()),
            "so is the default's"
        );
        assert_eq!(
            charter(name("audit"), 7, 41).await,
            Created::Spent,
            "the space id is taken"
        );
        assert_eq!(
            charter(name("audit"), 9, 40).await,
            Created::Spent,
            "the shard id is taken"
        );
        assert_eq!(
            charter(name("audit"), 8, 41).await,
            Created::Founded(Shard::whole(sp(8), ShardId::new(41))),
            "the next ids are free"
        );
        let registry = cluster.registry().await.expect("a meta leader");
        assert_eq!(registry.space(&name("ledger")), Some(&chartered), "by name");
        let map = registry.map(sp(7)).expect("routed");
        assert_eq!(map.locate(b"any key"), &ledger, "all of it");
        let made = cluster
            .create_space(&name("payments"))
            .await
            .expect("created");
        assert_eq!(made.space(), sp(9), "after the chartered spaces");
        assert_eq!(made.id(), ShardId::new(42), "after the chartered shards");
        cluster.shutdown().expect("shutdown");
    });
}

#[test]
fn a_crash_fault_tolerant_space_may_sync_only_so_often() {
    SimRuntime::with_seed(33).block_on(async {
        let mut cluster = Cluster::start(33, 3, Faults::default()).expect("start");
        cluster.settle().await.expect("settle");
        let name = |name: &str| -> SpaceName { name.parse().expect("a name") };
        let payments = cluster
            .create_space(&name("payments"))
            .await
            .expect("created")
            .space();
        let ledger = SpaceId::new(7);
        let chartered = cluster
            .charter_space(&name("ledger"), ledger, ShardId::new(40))
            .await;
        assert!(
            matches!(chartered, Some(Created::Founded(_))),
            "{chartered:?}"
        );
        let interval = Durability::Interval(Period::from_millis(50).expect("a period"));
        let keep = |called: &str, durability| {
            let cluster = &cluster;
            let called = name(called);
            async move {
                cluster
                    .keep(&called, durability)
                    .await
                    .expect("a meta leader")
            }
        };
        let recorded = Space::new(payments, Assurance::Cft);
        assert_eq!(
            keep("payments", interval).await,
            Keeping::Kept(recorded, interval),
            "kept"
        );
        assert_eq!(
            keep("default", interval).await,
            Keeping::Kept(Space::founding(), interval),
            "the default too"
        );
        let bft = Space::new(ledger, Assurance::Bft);
        assert_eq!(keep("ledger", interval).await, Keeping::Unkept(bft), "bft");
        assert_eq!(
            keep("ledger", Durability::Sync).await,
            Keeping::Kept(bft, Durability::Sync),
            "a bft space syncs each write anyway"
        );
        assert_eq!(
            keep("audit", interval).await,
            Keeping::Unknown(name("audit")),
            "no such space"
        );
        let registry = cluster.registry().await.expect("a meta leader");
        assert_eq!(registry.durability(payments), interval, "recorded");
        assert_eq!(
            registry.durability(SpaceId::DEFAULT),
            interval,
            "the default"
        );
        assert_eq!(registry.durability(ledger), Durability::Sync, "bft");
        assert_eq!(
            keep("payments", Durability::Sync).await,
            Keeping::Kept(recorded, Durability::Sync),
            "back"
        );
        let back = cluster.registry().await.expect("a meta leader");
        assert_eq!(back.durability(payments), Durability::Sync, "no record");
        assert_eq!(
            back.durability(SpaceId::DEFAULT),
            interval,
            "the default stays"
        );
        cluster.shutdown().expect("shutdown");
    });
}

//= docs/cluster.md#transactions-across-spaces
//# One transaction may span spaces of the same kind freely.
#[test]
fn a_transaction_spans_spaces_alike_in_assurance() {
    SimRuntime::with_seed(33).block_on(async {
        let mut cluster = Cluster::start(33, 3, Faults::default()).expect("start");
        cluster.settle().await.expect("settle");
        let payments: SpaceName = "payments".parse().expect("a name");
        let id = cluster
            .create_space(&payments)
            .await
            .expect("created")
            .space();
        cluster.settle().await.expect("settle");
        let mut committed = Transacted::Rejected;
        for _ in 0..5 {
            committed = here_and_there(&cluster, id).await;
            if matches!(committed, Transacted::Committed(_)) {
                break;
            }
        }
        assert!(
            matches!(committed, Transacted::Committed(_)),
            "commits: {committed:?}"
        );
        cluster.settle().await.expect("settle");
        for (node, holdings) in cluster.states().unwrap() {
            assert_eq!(
                holdings.get(b"k").as_deref(),
                Some(b"here".as_slice()),
                "{node}: here"
            );
            assert_eq!(
                holdings.get_in(id, b"k").as_deref(),
                Some(b"there".as_slice()),
                "{node}: there"
            );
        }
        assert!(cluster.unlocked(), "no lock left");
        cluster.shutdown().expect("shutdown");
    });
}

/// Writes `k` in the default space and in `other` in one transaction.
async fn here_and_there(cluster: &Cluster, other: SpaceId) -> Transacted {
    let mut txn = Coordinator::new(cluster).begin(SpaceId::DEFAULT);
    if txn.put(b"k", "here").await.is_err() || txn.put_in(other, b"k", "there").await.is_err() {
        return Transacted::Rejected;
    }
    txn.commit().await
}
