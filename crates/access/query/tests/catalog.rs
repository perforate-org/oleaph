//! The catalog of a namespace on a simulated cluster: names given numbers
//! by two writers at once, and a graph that one program writes by number
//! and another finds by name.

#![expect(
    clippy::unwrap_used,
    reason = "test code: a failure should panic with context"
)]

use oleaph_client::Direct;
use oleaph_data::{Beside, NodeId, PropertyId, Record, Value as _};
use oleaph_query::{Catalogs, Error, Name, Named, Unnamed};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sdk::{Db, EdgeLabel, NodeLabel};
use oleaph_shard::NamespaceId;
use oleaph_sim::{Cluster, Faults};
use oleaph_storage::WriteBatch;
use openraft_rt_sim::SimRuntime;

const HERE: NamespaceId = NamespaceId::DEFAULT;
/// The label a program gave its edges, by a number of its own.
const FOLLOWS: EdgeLabel = EdgeLabel::new(3);

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

/// Two writers name things at once: each name has one number.
async fn named_at_once(catalogs: Catalogs<'_, Cluster>) {
    assert_eq!(catalogs.read(HERE).await.unwrap().version(), 0, "none yet");
    let (person, city) = (name("Person"), name("City"));
    let one = [
        Named::NodeLabel(person.clone()),
        Named::Property(name("age")),
    ];
    let other = [
        Named::NodeLabel(city.clone()),
        Named::NodeLabel(person.clone()),
    ];
    let (one, other) =
        futures_util::join!(catalogs.learn(HERE, &one), catalogs.learn(HERE, &other));
    let (one, other) = (one.unwrap(), other.unwrap());
    let last = catalogs.read(HERE).await.unwrap();
    assert_eq!(last.version(), 2, "both changed it");
    assert!(last == one || last == other, "the later has all");
    for seen in [&one, &other] {
        assert_eq!(
            seen.node_label(&person),
            last.node_label(&person),
            "one number"
        );
    }
    assert_ne!(last.node_label(&person), last.node_label(&city), "two");
    assert_eq!(
        last.property(&name("age")),
        Some(PropertyId::new(0x8000)),
        "the first of its kind"
    );
    let again = catalogs.learn(HERE, &[Named::NodeLabel(city)]).await;
    assert_eq!(again.unwrap(), last, "nothing to change");
    let shouted = catalogs
        .learn(HERE, &[Named::NodeLabel(name("CITY"))])
        .await;
    assert!(
        matches!(shouted, Err(Error::Unnamed(Unnamed::Taken { .. }))),
        "a label but for its case"
    );
}

/// What is written under a name is found under its number, and the other
/// way about.
async fn by_name_and_by_number(cluster: &Cluster, catalogs: Catalogs<'_, Cluster>) {
    let graph = Db::new(cluster).graph(HERE);
    let catalog = catalogs.read(HERE).await.unwrap();
    let person: NodeLabel = catalog.node_label(&name("Person")).unwrap();
    let direct = Direct::new(cluster);
    let added = direct.add_vertex(HERE, &[person], &[]).await;
    let added = added.unwrap().unwrap();
    let index = u32::try_from(added.to_bits() & u64::from(u32::MAX)).unwrap();
    let alice = NodeId::new(added.vgp().get(), index);
    let bob = graph.add_node().await.unwrap();
    graph.add_edge(alice, bob, FOLLOWS).await.unwrap();
    assert_eq!(graph.node_labels(alice).await.unwrap(), [person], "kept");

    let age = catalog.property(&name("age")).unwrap();
    let key = Beside::records().key(alice);
    let record = Record::of([(age, vec![31])]).unwrap();
    let batch = WriteBatch::new().put(key.clone(), record.to_bytes());
    direct.store(HERE, batch).await.unwrap();
    let held = direct.get(HERE, &key).await.unwrap().unwrap();
    let held = Record::from_bytes(held).unwrap();
    assert_eq!(
        held.get(PropertyId::new(0x8000)),
        Some([31].as_slice()),
        "by number"
    );

    let follows = Named::EdgeLabel(name("follows"));
    let renamed = catalogs.call(HERE, FOLLOWS.id(), &follows).await.unwrap();
    let found = renamed.edge_label(&name("follows")).unwrap();
    assert_eq!(
        graph.neighbors(alice, found).await.unwrap(),
        [bob],
        "by name"
    );
    assert_eq!(
        catalogs.read(HERE).await.unwrap(),
        renamed,
        "and it is kept"
    );
}

#[test]
fn a_namespace_keeps_the_names_of_its_graph() {
    SimRuntime::with_seed(7).block_on(async {
        let mut cluster = Cluster::start(7, 3, Faults::default()).unwrap();
        cluster.settle().await.unwrap();
        let catalogs = Catalogs::new(&cluster);
        named_at_once(catalogs).await;
        by_name_and_by_number(&cluster, catalogs).await;
    });
}
