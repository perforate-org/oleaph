use std::net::SocketAddr;

use oleaph_storage::group::{Slot, Slots};
use oleaph_storage::{End, Span};

use super::{Cluster, Endpoint, Topology};
use crate::command::Asked;
use crate::refusal::Refusal;
use crate::reply::{Protocol, Reply};

fn addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

fn slot(number: u16) -> Slot {
    Slot::new(number).unwrap()
}

/// The slots from `first` up to, not with, `end`, as a shard holds them.
fn slots(first: u16, end: Option<u16>) -> Slots {
    let end = end.map_or(End::Unbounded, |end| {
        End::Before(slot(end).start().to_vec())
    });
    Slots::of(&Span::new(slot(first).start().to_vec(), end).unwrap()).unwrap()
}

/// Three gateways: node 1 asks, and leads slots 0 to 5460; node 2 leads
/// 5461 to 10922; node 3 leads the rest.
fn three() -> Cluster {
    Cluster::new(1, addr(6379))
        .gateway(2, addr(6380))
        .gateway(3, addr(6381))
        .led(slots(0, Some(5461)), 1)
        .led(slots(5461, Some(10923)), 2)
        .led(slots(10923, None), 3)
}

//= docs/redis.md#redis-cluster
//# For a key that another node leads it answers `MOVED <slot> <addr>`
#[test]
fn a_gateway_sends_a_client_to_the_slot_s_leader() {
    let cluster = three();
    assert_eq!(cluster.moved(slot(0)), None, "its own");
    assert_eq!(cluster.moved(slot(5460)), None, "its last");
    assert_eq!(
        cluster.moved(slot(5461)),
        Some(Refusal::Moved {
            slot: slot(5461),
            at: addr(6380).into()
        })
    );
    assert_eq!(
        cluster.moved(slot(16383)),
        Some(Refusal::Moved {
            slot: slot(16383),
            at: addr(6381).into()
        })
    );
    assert_eq!(
        Refusal::Moved {
            slot: slot(12182),
            at: addr(6381).into()
        }
        .to_string(),
        "MOVED 12182 127.0.0.1:6381"
    );
}

//= docs/redis.md#redis-cluster
//# If the leader serves no Redis, the node that was asked passes the command
//# on.
#[test]
fn slots_without_a_leader_with_a_gateway_are_the_gateway_s_own() {
    // Node 4 serves no Redis clients, and nothing names slots 100 on.
    let cluster = Cluster::new(1, addr(6379))
        .gateway(2, addr(6380))
        .led(slots(0, Some(50)), 2)
        .led(slots(50, Some(100)), 4);
    assert!(cluster.moved(slot(0)).is_some(), "led by node 2");
    assert_eq!(cluster.moved(slot(50)), None, "node 4 has no gateway");
    assert_eq!(cluster.moved(slot(100)), None, "no shard");
    assert_eq!(
        cluster.runs(),
        vec![(slot(0), slot(49), 2), (slot(50), Slot::LAST, 1)],
        "runs of one owner join"
    );
}

#[test]
fn every_slot_is_owned_once() {
    let cluster = Cluster::new(1, addr(6379))
        .gateway(2, addr(6380))
        .led(slots(10, Some(20)), 2)
        .led(slots(30, Some(40)), 1)
        .led(slots(40, Some(41)), 2);
    assert_eq!(
        cluster.runs(),
        vec![
            (slot(0), slot(9), 1),
            (slot(10), slot(19), 2),
            (slot(20), slot(39), 1),
            (slot(40), slot(40), 2),
            (slot(41), Slot::LAST, 1),
        ]
    );
    assert_eq!(
        Cluster::new(7, addr(1)).runs(),
        vec![(Slot::FIRST, Slot::LAST, 7)]
    );
}

#[test]
fn cluster_nodes_reads_as_redis_writes_it() {
    let Reply::Bulk(nodes) = three().answer(&Asked::Nodes) else {
        panic!("a bulk string");
    };
    assert_eq!(
        String::from_utf8(nodes).unwrap(),
        format!(
            "{:040x} 127.0.0.1:6379@16379 myself,master - 0 0 1 connected 0-5460\n\
             {:040x} 127.0.0.1:6380@16380 master - 0 0 1 connected 5461-10922\n\
             {:040x} 127.0.0.1:6381@16381 master - 0 0 1 connected 10923-16383\n",
            1, 2, 3
        )
    );
    let one = Cluster::new(1, addr(6379))
        .gateway(2, addr(6380))
        .led(slots(5, Some(6)), 2);
    let Reply::Bulk(alone) = one.answer(&Asked::Nodes) else {
        panic!("a bulk string");
    };
    assert!(
        String::from_utf8(alone).unwrap().contains("connected 5\n"),
        "a slot alone"
    );
}

#[test]
fn cluster_slots_names_each_run_s_gateway() {
    let Reply::Array(runs) = three().answer(&Asked::Slots) else {
        panic!("an array");
    };
    assert_eq!(runs.len(), 3);
    assert_eq!(
        runs.get(1),
        Some(&Reply::Array(vec![
            Reply::Integer(5461),
            Reply::Integer(10922),
            Reply::Array(vec![
                Reply::text("127.0.0.1"),
                Reply::Integer(6380),
                Reply::text(&format!("{:040x}", 2)),
            ]),
        ]))
    );
}

//= docs/redis.md#encrypt-the-connections
//# it is sent to the name that each node has in `--redis-cluster-name`
#[test]
fn a_gateway_with_a_name_is_reached_by_it() {
    let named = Endpoint::named(addr(6380), "n2.db.example".to_owned());
    let cluster = Cluster::new(1, addr(6379))
        .gateway(2, named)
        .led(slots(100, None), 2);
    let moved = cluster.moved(slot(100)).unwrap();
    assert_eq!(moved.to_string(), "MOVED 100 n2.db.example:6380");
    let told = |asked| {
        let mut out = Vec::new();
        cluster.answer(&asked).encode(Protocol::Resp3, &mut out);
        String::from_utf8(out).unwrap().replace("\r\n", " ")
    };
    let slots = told(Asked::Slots);
    let second = "$13 n2.db.example :6380 $40 0000000000000000000000000000000000000002 *2 $2 ip $9 127.0.0.1 ";
    assert!(slots.ends_with(second), "{slots}");
    assert!(slots.contains("*3 $9 127.0.0.1 :6379 "), "{slots}");
    let shards = told(Asked::Shards);
    for field in [
        "ip $9 127.0.0.1",
        "endpoint $13 n2.db.example",
        "hostname $13 n2.db.example",
    ] {
        assert!(shards.contains(field), "{field}: {shards}");
    }
    assert_eq!(shards.matches("hostname").count(), 1, "{shards}");
    let nodes = told(Asked::Nodes);
    assert!(
        nodes.contains(" 127.0.0.1:6380@16380,n2.db.example master"),
        "{nodes}"
    );
}

#[test]
fn cluster_shards_gives_each_gateway_its_slots() {
    let Reply::Array(shards) = three().answer(&Asked::Shards) else {
        panic!("an array");
    };
    assert_eq!(shards.len(), 3);
    let Some(Reply::Map(first)) = shards.first() else {
        panic!("a map");
    };
    assert_eq!(
        first.first(),
        Some(&(
            Reply::text("slots"),
            Reply::Array(vec![Reply::Integer(0), Reply::Integer(5460)])
        ))
    );
}

#[test]
fn the_rest_of_cluster_answers() {
    let cluster = three();
    assert_eq!(
        cluster.answer(&Asked::MyId),
        Reply::text(&format!("{:040x}", 1))
    );
    assert_eq!(
        cluster.answer(&Asked::KeySlot(b"foo".to_vec())),
        Reply::Integer(12182)
    );
    let Reply::Bulk(info) = cluster.answer(&Asked::Info) else {
        panic!("text");
    };
    let info = String::from_utf8(info).unwrap();
    assert!(info.contains("cluster_state:ok\r\n"), "{info}");
    assert!(info.contains("cluster_known_nodes:3\r\n"), "{info}");
    assert!(info.contains("cluster_size:3\r\n"), "{info}");
    // Node 2 owns no slot: it is known, but no part of the cluster's size.
    let idle = Cluster::new(1, addr(6379)).gateway(2, addr(6380));
    let Reply::Bulk(told) = idle.answer(&Asked::Info) else {
        panic!("text");
    };
    let told = String::from_utf8(told).unwrap();
    assert!(told.contains("cluster_known_nodes:2\r\n"), "{told}");
    assert!(told.contains("cluster_size:1\r\n"), "{told}");
    let Reply::Bulk(alone) = Cluster::new(1, addr(6379)).answer(&Asked::Info) else {
        panic!("text");
    };
    let alone = String::from_utf8(alone).unwrap();
    assert!(alone.contains("cluster_size:1\r\n"), "{alone}");
}

#[test]
fn a_topology_shows_the_cluster_last_set() {
    let topology = Topology::new(Cluster::new(1, addr(6379)));
    assert_eq!(*topology.get(), Cluster::new(1, addr(6379)));
    topology.set(three());
    assert_eq!(*topology.get(), three());
}
