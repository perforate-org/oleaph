use std::collections::{BTreeMap, BTreeSet};

use oleaph_net::Change;
use oleaph_raft::NodeId;
use oleaph_shard::ShardId;
use proptest::prelude::*;

use super::{Act, Host, Layout, Presence, Room, Seats, Step, VOTERS};

fn node(id: u64) -> NodeId {
    NodeId::new(id)
}

fn nodes(ids: &[u64]) -> BTreeSet<NodeId> {
    ids.iter().copied().map(node).collect()
}

/// A disk of `total` bytes, `free` of them free, of which a fifth is to stay
/// so.
const fn room(free: u64, total: u64) -> Room {
    Room::new((free, total), total.div_ceil(5))
}

/// A node that answers, with a disk of 1,000 bytes that is empty but for
/// what its shards take.
fn here() -> Host {
    Host::new(Presence::Here, Some(room(1_000, 1_000)), None)
}

fn in_presence(presence: Presence) -> Host {
    Host { presence, ..here() }
}

fn at(place: &str) -> Host {
    Host {
        place: Some(place.parse().unwrap()),
        ..here()
    }
}

/// Nodes 1 on, each as given.
fn hosts(hosts: impl IntoIterator<Item = Host>) -> BTreeMap<NodeId, Host> {
    (1..).map(node).zip(hosts).collect()
}

/// Shard `shard` of `bytes`, led by the first of `voters`.
fn seats(shard: u64, bytes: u64, voters: &[u64], learners: &[u64]) -> Seats {
    let leader = node(*voters.first().unwrap());
    Seats::new(
        (ShardId::new(shard), bytes),
        leader,
        (nodes(voters), nodes(learners)),
    )
}

/// The acts planned for each shard.
fn acts(hosts: BTreeMap<NodeId, Host>, shards: Vec<Seats>) -> Vec<(u64, Act)> {
    let steps = Layout::new(hosts, shards).steps().into_iter();
    steps
        .map(|step| (step.shard().get(), step.act().clone()))
        .collect()
}

fn invite(shard: u64, id: u64) -> (u64, Act) {
    (shard, Act::Invite(node(id)))
}

fn change(shard: u64, change: Change) -> (u64, Act) {
    (shard, Act::Change(change))
}

fn replace(shard: u64, gone: u64, by: u64) -> (u64, Act) {
    let (gone, by) = (node(gone), node(by));
    change(shard, Change::Replace { gone, by })
}

const META: u64 = 0;

//= docs/cluster.md#where-replicas-are
//# Once it has not answered for 30 minutes, the other nodes copy its shards
//# from the replicas that are left.
//= docs/cluster.md#where-replicas-are
//# A replica is copied before the one it replaces goes, and both change
//# places in one step, so a shard never counts on fewer votes than before.
#[test]
fn a_lost_node_is_replaced_by_the_one_that_holds_the_least() {
    let cluster = || {
        let lost = in_presence(Presence::Lost);
        hosts([here(), here(), lost, here(), here()])
    };
    let other = seats(2, 50, &[1, 2, 4], &[]);
    assert_eq!(
        acts(
            cluster(),
            vec![seats(1, 10, &[1, 2, 3], &[]), other.clone()]
        ),
        [invite(1, 5)],
        "a copy first"
    );
    assert_eq!(
        acts(cluster(), vec![seats(1, 10, &[1, 2, 3], &[5]), other]),
        [replace(1, 3, 5)],
        "then it votes"
    );
}

#[test]
fn a_node_that_is_quiet_for_a_while_keeps_its_shards_but_takes_none() {
    let quiet = || in_presence(Presence::Quiet);
    let shard = || seats(1, 10, &[1, 2, 3], &[]);
    assert_eq!(
        acts(hosts([here(), here(), quiet(), here()]), vec![shard()]),
        [],
        "it may come back"
    );
    let lost = || in_presence(Presence::Lost);
    assert_eq!(
        acts(
            hosts([here(), here(), lost(), quiet(), here(), here()]),
            vec![shard()]
        ),
        [invite(1, 5)]
    );
    let copying = seats(1, 10, &[1, 2, 3], &[4]);
    assert_eq!(
        acts(
            hosts([here(), here(), lost(), quiet(), here(), here()]),
            vec![copying]
        ),
        [change(1, Change::Leave(node(4)))],
        "nor does it go on taking one"
    );
}

//= docs/cluster.md#where-replicas-are
//# While more than a third do not answer, nothing is copied
#[test]
fn nothing_is_copied_while_more_than_a_third_are_silent_or_in_a_small_cluster() {
    let lost = || in_presence(Presence::Lost);
    let quiet = || in_presence(Presence::Quiet);
    let shard = || vec![seats(1, 10, &[1, 2, 3], &[])];
    assert_eq!(
        acts(hosts([here(), here(), lost(), here(), quiet()]), shard()),
        [],
        "two of five"
    );
    assert_eq!(
        acts(
            hosts([here(), here(), lost(), here(), quiet(), here()]),
            shard()
        ),
        [invite(1, 4)],
        "two of six"
    );
    assert_eq!(
        acts(hosts([here(), here(), lost()]), shard()),
        [],
        "nobody else"
    );
    let founded = vec![seats(1, 10, &[1], &[2, 3])];
    assert_eq!(
        acts(hosts([here(), here(), here()]), founded),
        [],
        "the operator says who votes"
    );
}

#[test]
fn a_new_shard_starts_on_the_least_full_nodes_that_answer_in_many_places() {
    let founders = |hosts, shards: Vec<Seats>| Layout::new(hosts, shards).founders();
    let shards = || vec![seats(1, 50, &[1, 2, 3], &[]), seats(2, 9, &[1, 4, 5], &[])];
    let six = || [here(), here(), here(), here(), here(), here()];
    let cluster = hosts(six());
    assert_eq!(founders(cluster, shards()), Some(nodes(&[4, 5, 6])));
    let mut away = six();
    away[3] = in_presence(Presence::Quiet);
    away[4] = in_presence(Presence::Draining);
    assert_eq!(founders(hosts(away), shards()), Some(nodes(&[2, 3, 6])));
    let apart = [at("tokyo/a"), at("osaka/a"), at("paris/a"), at("paris/a")];
    let spread = founders(hosts(apart), vec![seats(1, 50, &[1, 2, 3], &[])]);
    assert_eq!(spread, Some(nodes(&[1, 2, 4])), "one in each place");
    let full = || Host::new(Presence::Here, Some(room(100, 1_000)), None);
    assert_eq!(
        founders(hosts([here(), here(), full(), full()]), Vec::new()),
        None,
        "two have room"
    );
    assert_eq!(
        founders(hosts([here(), here(), here()]), Vec::new()),
        None,
        "each holds each shard"
    );
}

#[test]
fn a_node_takes_in_one_shard_at_a_time() {
    let lost = in_presence(Presence::Lost);
    let cluster = hosts([here(), here(), lost, here(), here()]);
    let four = (1..=4).map(|shard| seats(shard, 10, &[1, 2, 3], &[]));
    assert_eq!(
        acts(cluster.clone(), four.collect()),
        [invite(1, 4), invite(2, 5)],
        "the others wait"
    );
    let shards = vec![
        seats(1, 10, &[1, 2, 5], &[4]),
        seats(2, 10, &[1, 2, 3], &[]),
    ];
    let taken = acts(cluster, shards);
    assert!(
        taken.contains(&invite(2, 5)),
        "4 still takes one: {taken:?}"
    );
}

//= docs/cluster.md#where-replicas-are
//# If a shard needs a new replica and no node has room,
//# `oleaph_shards_without_room` on the `--metrics` page of the node that
//# leads `s0` is above zero
#[test]
fn a_shard_is_stuck_while_no_node_has_room_for_it() {
    let full = || Host::new(Presence::Here, Some(room(100, 1_000)), None);
    let lost = || in_presence(Presence::Lost);
    let stuck = |hosts, seats| Layout::new(hosts, vec![seats]).stuck();
    let whole = || seats(1, 10, &[1, 2, 3], &[]);
    let gone = [here(), here(), lost(), full()];
    assert_eq!(stuck(hosts(gone.clone()), whole()), 1);
    assert_eq!(acts(hosts(gone), vec![whole()]), []);
    let short = [here(), here(), here(), full()];
    assert_eq!(stuck(hosts(short.clone()), seats(1, 10, &[1, 2], &[3])), 0);
    assert_eq!(stuck(hosts(short), whole()), 0, "it needs none");
    let two = [here(), here(), full(), full()];
    assert_eq!(stuck(hosts(two), seats(1, 10, &[1, 2], &[])), 1);
    let room = [here(), here(), lost(), here()];
    assert_eq!(stuck(hosts(room), whole()), 0, "4 takes it");
    let small = [here(), here(), lost()];
    assert_eq!(stuck(hosts(small), whole()), 0, "the operator says");
}

//= docs/cluster.md#where-replicas-are
//# No replica moves to a node whose disk is more than 80 % full
#[test]
fn a_node_keeps_a_fifth_of_its_disk_free() {
    let with = |free| Host {
        room: Some(room(free, 1_000)),
        ..here()
    };
    let lost = || in_presence(Presence::Lost);
    let shard = || vec![seats(1, 100, &[1, 2, 3], &[])];
    assert_eq!(
        acts(
            hosts([here(), here(), lost(), with(299), with(300)]),
            shard()
        ),
        [invite(1, 5)]
    );
    assert_eq!(
        acts(hosts([here(), here(), lost(), with(299)]), shard()),
        [],
        "nobody has the room"
    );
    let four = vec![seats(1, 100, &[1, 2, 3, 5], &[])];
    assert_eq!(
        acts(hosts([here(), here(), lost(), with(299), here()]), four),
        [change(1, Change::Leave(node(3)))],
        "enough others hold it"
    );
}

#[test]
fn a_drained_leader_hands_its_lead_over_first() {
    let draining = || in_presence(Presence::Draining);
    let cluster = || hosts([draining(), here(), here(), here()]);
    assert_eq!(
        acts(cluster(), vec![seats(1, 10, &[1, 2, 3], &[])]),
        [(1, Act::Lead(node(2)))]
    );
    assert_eq!(
        acts(cluster(), vec![seats(1, 10, &[2, 1, 3], &[])]),
        [invite(1, 4)],
        "once another leads"
    );
    assert_eq!(
        acts(cluster(), vec![seats(1, 10, &[1], &[4])]),
        [replace(1, 1, 4)],
        "with nobody to hand it to"
    );
    let beside_quiet = hosts([draining(), in_presence(Presence::Quiet), here(), here()]);
    assert_eq!(
        acts(beside_quiet, vec![seats(1, 10, &[1, 2, 3], &[])]),
        [(1, Act::Lead(node(3)))],
        "to one that answers"
    );
    let last = hosts([here(), here(), here(), draining()]);
    assert_eq!(
        acts(last, vec![seats(1, 10, &[1, 2, 3], &[4])]),
        [change(1, Change::Leave(node(4)))],
        "it takes no other"
    );
}

#[test]
fn a_lost_voter_goes_before_a_drained_one() {
    let (lost, draining) = (Presence::Lost, Presence::Draining);
    let cluster = hosts([
        here(),
        in_presence(draining),
        in_presence(lost),
        here(),
        here(),
    ]);
    assert_eq!(
        acts(cluster, vec![seats(1, 10, &[1, 2, 3], &[4])]),
        [replace(1, 3, 4)]
    );
}

#[test]
fn a_shard_of_a_grown_cluster_gets_three_voters() {
    let cluster = || hosts([here(), here(), here(), here()]);
    let vote = |id| change(1, Change::Vote(node(id)));
    assert_eq!(
        acts(cluster(), vec![seats(1, 10, &[1], &[2, 3, 4])]),
        [vote(2)]
    );
    assert_eq!(
        acts(cluster(), vec![seats(1, 10, &[1, 2], &[])]),
        [invite(1, 3)]
    );
    assert_eq!(
        acts(cluster(), vec![seats(1, 10, &[1, 2, 3], &[4])]),
        [replace(1, 3, 4)],
        "one takes the place of another as full as it"
    );
}

//= docs/cluster.md#where-replicas-are
//# Replicas of a shard are spread over as many `--place`s as there are.
#[test]
fn voters_stand_in_as_many_data_centers_as_they_can() {
    let lost = Host {
        presence: Presence::Lost,
        ..at("tokyo/c")
    };
    let cluster = hosts([
        at("tokyo/a"),
        at("tokyo/b"),
        lost,
        at("tokyo/a"),
        at("tokyo/d"),
    ]);
    let full = seats(2, 500, &[1, 2, 5], &[]);
    assert_eq!(
        acts(cluster, vec![seats(1, 10, &[1, 2, 3], &[]), full]),
        [invite(1, 5)],
        "though it is fuller"
    );
    let tokyo = || hosts([at("tokyo/a"), at("tokyo/a"), at("tokyo/b"), at("tokyo/c")]);
    let shard = |learners: &[u64]| vec![seats(1, 0, &[1, 2, 3], learners)];
    assert_eq!(acts(tokyo(), shard(&[])), [invite(1, 4)], "a third one");
    assert_eq!(
        acts(tokyo(), shard(&[4])),
        [replace(1, 2, 4)],
        "of the two that stand in one"
    );
}

//= docs/cluster.md#add-and-remove-nodes
//# Once three do, the node takes in `s0` alone, and shards move to it on
//# their own.
//= docs/cluster.md#where-replicas-are
//# Replicas move from the fullest nodes to those with the most room.
#[test]
fn a_shard_moves_from_a_full_node_to_an_empty_one() {
    let cluster = || hosts([here(), here(), here(), here()]);
    let four = || {
        [40, 30, 20, 10]
            .into_iter()
            .zip(1..)
            .map(|(bytes, shard)| seats(shard, bytes, &[1, 2, 3], &[]))
    };
    assert_eq!(
        acts(cluster(), four().collect()),
        [invite(1, 4)],
        "the largest that evens them out"
    );
    let mut taking: Vec<Seats> = four().collect();
    taking[0] = seats(1, 40, &[1, 2, 3], &[4]);
    assert_eq!(acts(cluster(), taking), [replace(1, 3, 4)]);
    // 100 bytes on each of the others, 90 on the fourth.
    let even = vec![
        seats(1, 50, &[1, 2, 3], &[]),
        seats(2, 50, &[1, 2, 4], &[]),
        seats(3, 40, &[4, 3, 1], &[]),
    ];
    let taken = acts(cluster(), even);
    assert!(
        !taken
            .iter()
            .any(|(_, act)| matches!(act, Act::Invite(id) if *id == node(1))),
        "nothing goes to the fullest: {taken:?}"
    );
    let one = vec![seats(1, 90, &[1, 2, 3], &[])];
    assert_eq!(
        acts(cluster(), one),
        [],
        "the only shard would leave another as empty"
    );
}

#[test]
fn a_shard_stays_where_moving_it_gains_little() {
    // Of equal size, as they do not say: 500 bytes on each of the first
    // three, and `least` on the others.
    let moved = |least| {
        let unsaid = || Host::new(Presence::Here, None, None);
        let shards = vec![
            seats(1, 50, &[1, 2, 3], &[]),
            seats(2, 450, &[1, 2, 3], &[]),
            seats(3, least, &[4, 5, 6], &[]),
        ];
        acts(hosts((0..6).map(|_| unsaid())), shards)
    };
    assert_eq!(moved(400), [], "fuller by just a quarter");
    assert_eq!(moved(399), [invite(1, 6)], "by more");
    let small = Host::new(Presence::Here, Some(room(500, 1_000)), None);
    let shards = vec![seats(1, 400, &[1, 2, 3], &[]), seats(2, 0, &[1, 2, 3], &[])];
    assert_eq!(
        acts(hosts([here(), here(), here(), small]), shards),
        [],
        "an empty shard evens nothing out"
    );
}

#[test]
fn a_learner_that_evens_nothing_out_goes() {
    let cluster = hosts([here(), here(), here(), here()]);
    let shards = vec![
        seats(1, 10, &[1, 2, 3], &[4]),
        seats(2, 100, &[4, 5, 6], &[]),
    ];
    let taken = acts(cluster, shards);
    assert!(
        taken.contains(&change(1, Change::Leave(node(4)))),
        "{taken:?}"
    );
}

#[test]
fn a_larger_disk_takes_more() {
    let large = Host {
        room: Some(room(4_000, 4_000)),
        ..here()
    };
    let lost = in_presence(Presence::Lost);
    let cluster = |fourth| hosts([here(), here(), lost.clone(), fourth, here()]);
    let shards = || {
        vec![
            seats(1, 10, &[1, 2, 3], &[]),
            seats(2, 100, &[1, 2, 4], &[]),
            seats(3, 50, &[1, 2, 5], &[]),
        ]
    };
    assert_eq!(acts(cluster(here()), shards()), [invite(1, 5)]);
    assert_eq!(acts(cluster(large), shards()), [invite(1, 4)]);
    // Of a disk whose size nobody knows, only the bytes count.
    let unknown = Host {
        room: None,
        ..here()
    };
    assert_eq!(acts(cluster(unknown), shards()), [invite(1, 5)]);
}

//= docs/cluster.md#where-replicas-are
//# Three of them vote, or five in a cluster of five nodes or more.
#[test]
fn the_meta_shard_keeps_three_or_five_voters_and_every_node() {
    let of = |third| hosts([here(), here(), in_presence(third), here(), here()]);
    let meta = || seats(META, 10, &[1, 2, 3], &[4, 5]);
    let voting = |id| change(META, Change::Vote(node(id)));
    assert_eq!(acts(of(Presence::Here), vec![meta()]), [voting(4)]);
    let four = seats(META, 10, &[1, 2, 3, 4], &[5]);
    assert_eq!(acts(of(Presence::Here), vec![four]), [voting(5)]);
    let six = hosts([here(), here(), here(), here(), here(), here()]);
    let five = seats(META, 10, &[1, 2, 3, 4, 5], &[6]);
    assert_eq!(acts(six, vec![five]), [], "no more than five");
    assert_eq!(acts(of(Presence::Quiet), vec![meta()]), [], "of four nodes");
    assert_eq!(
        acts(of(Presence::Lost), vec![meta()]),
        [replace(META, 3, 4)]
    );
    assert_eq!(
        acts(of(Presence::Draining), vec![meta()]),
        [replace(META, 3, 4)]
    );
    let holds = seats(1, 10, &[1, 3, 2], &[5]);
    assert_eq!(
        acts(of(Presence::Draining), vec![meta(), holds]),
        [replace(1, 3, 5)],
        "it is told through its replica until it holds no other"
    );
    assert_eq!(
        acts(of(Presence::Here), vec![seats(META, 10, &[1], &[2, 3])]),
        [change(META, Change::Vote(node(2)))]
    );
    let draining = hosts([in_presence(Presence::Draining), here(), here(), here()]);
    assert_eq!(
        acts(draining, vec![seats(META, 10, &[1, 2, 3], &[4])]),
        [(META, Act::Lead(node(2)))]
    );
}

//= docs/cluster.md#where-replicas-are
//# In a cluster of more than 12 nodes, each shares shards with about ten
//# others.
#[test]
fn a_node_is_crowded_by_an_eleventh_partner() {
    // Node 1 of 13 shares a shard with each of `partners`.
    let crowded = |partners: &[u64], stay: u64| {
        let shards = (1..)
            .zip(partners)
            .map(|(id, other)| seats(id, 1, &[1, *other], &[]));
        let layout = Layout::new(hosts((0..13).map(|_| here())), shards);
        layout.crowded(&nodes(&[stay]), node(1))
    };
    let (nine, ten) = (
        [2, 3, 4, 5, 6, 7, 8, 9, 10],
        [2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
    );
    let eleven = [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
    assert_eq!(crowded(&nine, 13), 0, "a tenth");
    assert_eq!(crowded(&ten, 13), 1, "an eleventh");
    assert_eq!(crowded(&eleven, 2), 0, "one it shares with already");
}

//= docs/cluster.md#where-replicas-are
//# In a cluster of more than 12 nodes, each shares shards with about ten
//# others.
#[test]
fn a_node_of_a_large_cluster_shares_shards_with_few_others() {
    // Node 1 shares shards with 2 to 11.
    let shards = || {
        let pairs = [(2, 3), (4, 5), (6, 7), (8, 9), (10, 11)];
        let mut shards: Vec<Seats> = (1..)
            .zip(pairs)
            .map(|(shard, (one, other))| seats(shard, 100, &[1, one, other], &[]))
            .collect();
        shards.push(seats(6, 10, &[1, 2, 14], &[]));
        shards
    };
    let cluster = |count: usize| {
        let mut cluster = hosts(std::iter::repeat_with(here).take(count));
        let _was = cluster.insert(node(14), in_presence(Presence::Lost));
        cluster
    };
    assert_eq!(
        acts(cluster(14), shards()).last(),
        Some(&invite(6, 3)),
        "a partner of both, though 12 and 13 are empty"
    );
    let few: Vec<Seats> = vec![
        seats(1, 100, &[1, 2, 3], &[]),
        seats(2, 10, &[1, 2, 14], &[]),
    ];
    assert_eq!(
        acts(cluster(14), few),
        [invite(2, 4)],
        "an empty one while they share with few"
    );
}

/// A cluster that does as the plan says at once.
#[derive(Debug, Clone)]
struct Model {
    hosts: BTreeMap<NodeId, Host>,
    shards: BTreeMap<ShardId, Seats>,
}

impl Model {
    fn layout(&self) -> Layout {
        // A shard whose leader is lost elected another.
        let shards = self.shards.values().cloned().map(|mut seats| {
            let stays = |id: &NodeId| self.hosts[id].presence != Presence::Lost;
            if !stays(&seats.leader) {
                seats.leader = *seats.voters.iter().find(|id| stays(id)).unwrap();
            }
            seats
        });
        Layout::new(self.hosts.clone(), shards)
    }

    fn take(&mut self, step: &Step) {
        let seats = self.shards.get_mut(&step.shard()).unwrap();
        seats.leader = step.leader();
        match step.act() {
            Act::Lead(to) => {
                assert!(seats.voters.contains(to), "a voter leads");
                seats.leader = *to;
            }
            Act::Invite(by) => {
                assert_eq!(self.hosts[by].presence, Presence::Here);
                assert!(!seats.voters.contains(by));
                assert!(seats.learners.insert(*by), "a new one");
            }
            Act::Change(Change::Vote(by)) => {
                assert!(seats.learners.remove(by));
                assert!(seats.voters.insert(*by));
            }
            Act::Change(Change::Replace { gone, by }) => {
                assert!(seats.learners.remove(by));
                assert!(seats.voters.remove(gone));
                assert!(seats.voters.insert(*by));
                if seats.leader == *gone {
                    seats.leader = *by;
                }
            }
            Act::Change(Change::Leave(gone)) => {
                let voted = seats.voters.remove(gone);
                assert!(voted || seats.learners.remove(gone));
                assert!(!voted || seats.voters.len() >= VOTERS, "enough stay");
            }
            Act::Change(other) => panic!("{other:?}"),
        }
    }
}

/// Clusters of 4 to 8 nodes, of which node 3 may be lost or drained, with
/// up to 8 shards on nodes picked by chance.
fn models() -> impl Strategy<Value = Model> {
    let presence = prop_oneof![
        Just(Presence::Here),
        Just(Presence::Lost),
        Just(Presence::Draining)
    ];
    (4_u64..=8, presence, proptest::bool::ANY).prop_flat_map(|(count, presence, placed)| {
        let ids: Vec<u64> = (1..=count).collect();
        let voters = proptest::sample::subsequence(ids, VOTERS);
        let shards = proptest::collection::vec((voters, 0_u64..60), 1..=8);
        shards.prop_map(move |shards| {
            let host = |id: u64| Host {
                presence: if id == 3 { presence } else { Presence::Here },
                room: Some(room(10_000, 10_000)),
                place: placed
                    .then_some(["tokyo/a", "tokyo/b", "osaka/a", "osaka/b"])
                    .and_then(|places| places.into_iter().cycle().nth(id.try_into().unwrap()))
                    .map(|place| place.parse().unwrap()),
            };
            let shards = shards
                .into_iter()
                .zip(1..)
                .map(|((on, bytes), shard)| (ShardId::new(shard), seats(shard, bytes, &on, &[])));
            Model {
                hosts: (1..=count).map(|id| (node(id), host(id))).collect(),
                shards: shards.collect(),
            }
        })
    })
}

proptest! {
    //= docs/cluster.md#add-and-remove-nodes
    //# The other nodes take its replicas over first, so every shard keeps
    //# three replicas throughout.
    //= docs/cluster.md#where-replicas-are
    //# Replicas of a shard are spread over as many `--place`s as there are.
    //= docs/cluster.md#where-replicas-are
    //# A replica is copied before the one it replaces goes, and both change
    //# places in one step, so a shard never counts on fewer votes than
    //# before.
    #[test]
    fn a_cluster_settles_with_every_shard_on_nodes_that_stay(model in models()) {
        let mut model = model;
        for round in 0.. {
            prop_assert!(round < 200, "it goes on for good");
            let steps = model.layout().steps();
            if steps.is_empty() {
                break;
            }
            let shards: BTreeSet<ShardId> = steps.iter().map(Step::shard).collect();
            prop_assert_eq!(shards.len(), steps.len(), "one step for each shard");
            for step in &steps {
                model.take(step);
            }
            let taking = model.shards.values().flat_map(|seats| &seats.learners);
            let taking: Vec<&NodeId> = taking.collect();
            let apart: BTreeSet<&&NodeId> = taking.iter().collect();
            prop_assert_eq!(apart.len(), taking.len(), "one shard at a time: {:?}", taking);
        }
        for seats in model.shards.values() {
            prop_assert_eq!(seats.voters.len(), VOTERS);
            prop_assert!(seats.learners.is_empty());
            let stay = seats.voters.iter().all(|id| model.hosts[id].presence == Presence::Here);
            prop_assert!(stay, "{:?}", seats);
            let layout = model.layout();
            let places: BTreeSet<_> = model
                .hosts
                .iter()
                .filter(|(_, host)| host.presence == Presence::Here)
                .map(|(_, host)| host.place.clone())
                .collect();
            prop_assert_eq!(layout.places(&seats.voters), places.len().min(VOTERS));
        }
    }
}
