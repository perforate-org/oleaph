//! What a machine keeps of what each version changed.

use oleaph_cft::{Index, Machine as _};
use oleaph_feed::{Act, Forgotten};
use oleaph_graph::{Change, Deed, GlobalVertexId, Vgp};
use oleaph_shard::{Epoch, ShardId, Split};
use oleaph_storage::{Command, Deadline, Install, Lifetime, Recording, WriteBatch};

use super::{Keys, Replica, SHARD, ShardMachine, members, send};
use crate::proposal::Proposal;
use crate::replica::cft::order::Order;

/// The entry at `index` is `command`, a millisecond after the one before.
fn apply(machine: &mut ShardMachine, index: u64, command: Command) {
    let proposal = Proposal::new(command, Deadline::from_millis(index)).unwrap();
    let order = Order::Command(proposal).encode().unwrap();
    let applied = machine.apply(Index::new(index), &order);
    assert!(applied.is_ok(), "{applied:?}");
}

fn put(key: &str) -> Command {
    Command::Kv(WriteBatch::new().put(key, key))
}

const fn record(recording: Recording) -> Command {
    Command::Install(Install::Recording(recording))
}

/// The keys written after the entry at `after`, each with the moment of that;
/// or since when it knows any.
fn written(machine: &ShardMachine, after: u64) -> Result<Vec<(u64, String)>, u64> {
    let look = machine.changes(Deadline::from_millis(after)).unwrap();
    let look = look.expect("changes are kept");
    let changes = look.map_err(|Forgotten(since)| since.nanos().div_euclid(1_000_000))?;
    let changes = changes.read(usize::MAX).unwrap();
    let entries = changes.entries.into_iter().flat_map(|entry| {
        let moment = entry.moment.nanos().div_euclid(1_000_000);
        entry.acts.into_iter().map(move |act| match act {
            Act::Put {
                key,
                value,
                lifetime: Lifetime::Lasting,
            } if key == value => (moment, String::from_utf8(key).unwrap()),
            other => panic!("{other:?}"),
        })
    });
    Ok(entries.collect())
}

fn keys(of: &[(u64, &str)]) -> Result<Vec<(u64, String)>, u64> {
    Ok(of
        .iter()
        .map(|(at, key)| (*at, (*key).to_owned()))
        .collect())
}

/// A machine that keeps what the entries from the third on changed, which put
/// `c`, `d` and `e`; the last command only moves the clock on.
fn recorded(replica: &Replica) -> ShardMachine {
    let mut machine = replica.open();
    apply(&mut machine, 1, put("a"));
    apply(&mut machine, 2, record(Recording::Changes));
    for (index, key) in [(3, "c"), (4, "d"), (5, "e")] {
        apply(&mut machine, index, put(key));
    }
    apply(&mut machine, 6, Command::Tick);
    machine
}

#[test]
fn what_changes_is_kept_from_when_that_is_asked_for() {
    for medium in [Keys::InMemory, Keys::InPages] {
        let replica = Replica::new(medium);
        let mut machine = replica.open();
        apply(&mut machine, 1, put("a"));
        assert!(machine.changes(Deadline::ZERO).unwrap().is_none());
        let replica = Replica::new(medium);
        let mut machine = recorded(&replica);
        assert_eq!(written(&machine, 1), Err(2));
        let all = [(3, "c"), (4, "d"), (5, "e")];
        assert_eq!(written(&machine, 2), keys(&all));
        assert_eq!(written(&machine, 4), keys(&[(5, "e")]));
        apply(&mut machine, 7, record(Recording::Nothing));
        assert!(machine.changes(Deadline::ZERO).unwrap().is_none());
        apply(&mut machine, 8, put("f"));
        apply(&mut machine, 9, record(Recording::Changes));
        assert_eq!(written(&machine, 7), Err(9), "it is kept anew");
    }
}

#[test]
fn a_change_of_the_graph_is_kept() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = recorded(&replica);
    let add = Change::AddNode {
        vgp: Vgp::new(3),
        labels: Vec::new(),
    };
    apply(&mut machine, 7, Command::Graph(add));
    apply(&mut machine, 8, Command::Tick);
    let look = machine.changes(Deadline::from_millis(6)).unwrap();
    let changes = look.unwrap().unwrap().read(usize::MAX).unwrap();
    let [entry] = changes.entries.as_slice() else {
        panic!("{changes:?}");
    };
    let vertex = GlobalVertexId::from_bits(u64::from(Vgp::new(3).get()) << 32).unwrap();
    assert_eq!(entry.acts, [Act::Graph(Deed::Added(vertex))]);
}

/// A replica that starts again from what it stored last applies the entries
/// after it again.
#[test]
fn nothing_is_lost_or_told_twice_by_a_restart() {
    for medium in [Keys::InMemory, Keys::InPages] {
        let replica = Replica::new(medium);
        let mut machine = recorded(&replica);
        let _image = machine.image(Index::new(6)).unwrap();
        apply(&mut machine, 7, put("g"));
        drop(machine);
        let mut machine = replica.open();
        assert_eq!(machine.applied(), Index::new(6));
        apply(&mut machine, 7, put("g"));
        apply(&mut machine, 8, put("h"));
        apply(&mut machine, 9, Command::Tick);
        let all = [(3, "c"), (4, "d"), (5, "e"), (7, "g"), (8, "h")];
        assert_eq!(written(&machine, 2), keys(&all));
    }
}

#[test]
fn files_that_were_lost_or_damaged_are_begun_anew() {
    let replica = Replica::new(Keys::InMemory);
    let changes = replica.layout.home(SHARD).changes();
    let mut machine = recorded(&replica);
    let _image = machine.image(Index::new(6)).unwrap();
    drop(machine);
    for file in std::fs::read_dir(&changes).unwrap() {
        std::fs::write(file.unwrap().path(), b"nothing of ours").unwrap();
    }
    let mut machine = replica.open();
    apply(&mut machine, 7, put("g"));
    apply(&mut machine, 8, Command::Tick);
    assert_eq!(written(&machine, 5), Err(6));
    assert_eq!(written(&machine, 6), keys(&[(7, "g")]));
}

#[test]
fn a_replica_that_takes_anothers_state_begins_anew() {
    for medium in [Keys::InMemory, Keys::InPages] {
        let [from, to] = [(), ()].map(|()| Replica::new(medium));
        let mut source = recorded(&from);
        let mut target = to.open();
        apply(&mut target, 1, put("a"));
        apply(&mut target, 2, record(Recording::Changes));
        apply(&mut target, 3, put("c"));
        send(&mut source, &mut target);
        apply(&mut target, 7, put("g"));
        apply(&mut target, 8, Command::Tick);
        assert_eq!(written(&target, 2), Err(6), "it knows not what d and e did");
        assert_eq!(written(&target, 6), keys(&[(7, "g")]));
    }
}

/// The shard that was split still tells what it did before, and the other half
/// that it did nothing then.
#[test]
fn both_halves_of_a_split_shard_go_on() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = recorded(&replica);
    let split = Split::new(*b"m", ShardId::new(9), Epoch::ZERO);
    let order = Order::Split(Proposal::split(split).unwrap(), members());
    let order = order.encode().unwrap();
    assert!(machine.apply(Index::new(7), &order).is_ok());
    replica.nursery.sown(ShardId::new(9)).unwrap();
    let _planted = replica.layout.plant_snapshot(ShardId::new(9)).unwrap();
    let mut right = replica.open_shard(ShardId::new(9));
    apply(&mut machine, 8, put("b"));
    apply(&mut right, 8, put("z"));
    for half in [&mut machine, &mut right] {
        apply(half, 9, Command::Tick);
    }
    let all = [(3, "c"), (4, "d"), (5, "e"), (8, "b")];
    assert_eq!(written(&machine, 2), keys(&all));
    assert_eq!(written(&right, 0), keys(&[(8, "z")]));
}
