//! What a machine makes of the entries it applied, in short, which it compares
//! with the others.

use lara_graph::{EdgeLabel, NodeId as Vertex, NodeLabel};
use oleaph_cft::{Footprint, Index, Machine as _};
use oleaph_graph::{AnyProperty, Change, EdgeValue, Ends, GlobalVertexId, PropertyValue, Vgp};
use oleaph_shard::ShardId;
use oleaph_storage::{
    Command, Deadline, Decide, Decision, Draft, Lifetime, Outline, Prepare, Primary, TxnId,
    Version, WriteBatch,
};

use super::{
    Course, Keys, Order, Release, Replica, SHARD, ShardMachine, Step, meet, order, send, split,
};

const VGP: Vgp = Vgp::new(3);

fn vertex(node: u32) -> GlobalVertexId {
    GlobalVertexId::new(VGP, Vertex::new(node))
}

fn ends() -> Ends {
    Ends::new(vertex(0), EdgeLabel::new(1), vertex(1))
}

fn linked(value: u64) -> Command {
    Command::Graph(Change::AddEdgeWithValue {
        ends: ends(),
        value: EdgeValue::of(&value).unwrap(),
    })
}

/// A transaction that reads nothing and writes a key, prepared and decided.
fn across() -> [Command; 2] {
    let (id, primary) = (TxnId::new(7), Primary::new(super::SpaceId::DEFAULT, *b"t"));
    let until = Deadline::from_millis(1 << 20);
    let mut draft = Draft::new(Version::ZERO);
    draft.put("t", "across");
    let part = draft.into_part(super::SpaceId::DEFAULT);
    let outline = Outline::of([part.digest().unwrap()]).unwrap();
    let prepare = Prepare::new(id, primary.clone(), until, outline, part);
    let decision = Decision::Committed(Deadline::from_millis(9));
    [
        Command::Prepare(prepare),
        Command::Decide(Decide::new(id, primary, until, decision)),
    ]
}

/// A bit of everything that a shard is asked to do.
fn commands() -> Vec<Command> {
    let batch = WriteBatch::new;
    let until = Lifetime::Until(Deadline::from_millis(1 << 20));
    let node = || {
        Command::Graph(Change::AddNode {
            vgp: VGP,
            labels: vec![NodeLabel::new(5)],
        })
    };
    let mut all = vec![
        Command::Kv(batch().put("a", "1").put([9], vec![7; 9_000])),
        Command::Kv(batch().put("a", "2").put("b", "1").delete([9])),
        Command::Kv(batch().put_for("c", "1", until)),
        Command::Kv(batch().delete("nothing")),
        node(),
        node(),
        linked(1),
        linked(2),
        Command::Graph(Change::SetProperty {
            vertex: vertex(0),
            property: AnyProperty::new(1),
            value: PropertyValue::of(&8_u32).unwrap(),
        }),
        Command::Graph(Change::RemoveEdge(ends())),
        Command::Graph(Change::RemoveNode(vertex(1))),
        Command::Tick,
    ];
    all.extend(across());
    all
}

/// The footprint of `machine` after each of `orders`, applied after what it
/// holds.
fn footprints(machine: &mut ShardMachine, orders: &[Vec<u8>]) -> Vec<Footprint> {
    let first = machine.applied().get();
    let after = (first..).skip(1).zip(orders).map(|(index, order)| {
        let applied = machine.apply(Index::new(index), order);
        assert!(applied.is_ok(), "{index}: {applied:?}");
        machine.footprint()
    });
    after.collect()
}

fn orders(commands: Vec<Command>) -> Vec<Vec<u8>> {
    commands.into_iter().map(order).collect()
}

/// The footprint of a replica that applied `orders` alone.
fn alone(orders: &[Vec<u8>]) -> Footprint {
    let replica = Replica::new(Keys::InMemory);
    *footprints(&mut replica.open(), orders).last().unwrap()
}

/// A shard goes on at the level it was on after `times` tries of the next one.
fn went_back(times: usize) -> Vec<u8> {
    let steps = [Step::Raise, Step::Lower].into_iter().cycle();
    let mut steps = steps.take(2 * times);
    let course = steps.try_fold(Course::first(Release::OURS), Course::then);
    Order::Course(course.unwrap()).encode().unwrap()
}

#[test]
fn replicas_that_keep_their_keys_apart_are_alike_after_each_entry() {
    let mut orders = vec![meet(1), meet(2)];
    orders.extend(self::orders(commands()));
    orders.push(split(9).encode().unwrap());
    orders.extend(self::orders(vec![Command::Kv(
        WriteBatch::new().put([1], "left"),
    )]));
    let all = [Keys::InMemory, Keys::InPages].map(|keys| {
        let replica = Replica::new(keys);
        let mut machine = replica.open();
        let left = footprints(&mut machine, &orders);
        replica.nursery.sown(ShardId::new(9)).unwrap();
        let planted = match keys {
            Keys::InMemory => replica.layout.plant_snapshot(ShardId::new(9)),
            Keys::InPages => replica.nursery.plant_pages(ShardId::new(9)),
        };
        let _planted = planted.unwrap();
        let right = replica.open_shard(ShardId::new(9)).footprint();
        (left, right)
    });
    assert_eq!(all[0], all[1]);
    let (left, right) = &all[0];
    assert_ne!(*right, Footprint::NONE, "a half tells what it came of");
    let mut told: Vec<_> = left.iter().chain([right]).map(|one| one.get()).collect();
    told.sort_unstable();
    told.dedup();
    assert_eq!(told.len(), left.len() + 1, "each tells of all before");
}

#[test]
fn an_image_makes_a_replica_alike_and_it_stays_so_as_it_opens_again() {
    for (from, to) in [
        (Keys::InMemory, Keys::InPages),
        (Keys::InPages, Keys::InMemory),
    ] {
        let (leader, follower) = (Replica::new(from), Replica::new(to));
        let (mut sent, mut taken) = (leader.open(), follower.open());
        let other = [Command::Kv(WriteBatch::new().put("astray", "1"))];
        let _gone = footprints(&mut taken, &orders(other.into()));
        let _before = footprints(&mut sent, &orders(commands()));
        send(&mut sent, &mut taken);
        assert_eq!(taken.footprint(), sent.footprint(), "as the image");
        drop(taken);
        taken = follower.open_shard(SHARD);
        assert_eq!(taken.footprint(), sent.footprint(), "on disk too");
        let next = orders(vec![linked(3)]);
        let on = [&mut sent, &mut taken].map(|machine| footprints(machine, &next));
        assert_eq!(on[0], on[1], "and as it goes on");
    }
}

#[test]
fn whatever_an_entry_did_otherwise_shows() {
    let put = |key: &str, value: &str| Command::Kv(WriteBatch::new().put(key, value));
    let until = |moment| {
        let until = Lifetime::Until(Deadline::from_millis(moment));
        Command::Kv(WriteBatch::new().put_for("a", "1", until))
    };
    let node = |label| {
        Command::Graph(Change::AddNode {
            vgp: VGP,
            labels: vec![NodeLabel::new(label)],
        })
    };
    let ways = [
        vec![put("a", "1")],
        vec![put("a", "2")],
        vec![put("b", "1")],
        vec![until(1 << 20)],
        vec![until(1 << 21)],
        vec![Command::Kv(WriteBatch::new().put("a", "1").put("b", "1"))],
        vec![Command::Tick],
        vec![node(1)],
        vec![node(2)],
        vec![put("a", "1"), put("a", "1")],
        vec![put("a", "1"), Command::Kv(WriteBatch::new().delete("a"))],
        across()[..1].to_vec(),
        across().to_vec(),
    ];
    let mut ways: Vec<_> = ways.map(orders).into();
    ways.extend([1, 2].map(|times| vec![went_back(times)]));
    let count = ways.len();
    let mut told: Vec<_> = ways.iter().map(|way| alone(way).get()).collect();
    told.sort_unstable();
    told.dedup();
    assert_eq!(told.len(), count);
}
