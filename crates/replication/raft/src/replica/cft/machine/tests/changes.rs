//! What a machine keeps of what each version changed.

use lara_graph::NodeLabel;
use oleaph_cft::{Index, Machine as _};
use oleaph_consensus::History;
use oleaph_feed::Act;
use oleaph_graph::{Change, Deed, GlobalVertexId};
use oleaph_shard::{Epoch, ShardId, Split};
use oleaph_storage::{Command, Deadline, Install, Lifetime, Recording, WriteBatch, group};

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

fn history(machine: &ShardMachine, after: u64) -> History {
    let time = (Deadline::from_millis(after), Deadline::from_millis(1 << 20));
    machine.history(time, Deadline::ZERO).unwrap()
}

/// The keys written after the entry at `after`, each with the moment of that.
fn written(machine: &ShardMachine, after: u64) -> Vec<(u64, String)> {
    let known = history(machine, after);
    let History::Changed { changes, .. } = known else {
        panic!("changes are kept: {known:?}");
    };
    let entries = changes.entries.into_iter().flat_map(|entry| {
        let moment = entry.moment.nanos().div_euclid(1_000_000);
        entry.acts.into_iter().map(move |act| {
            let Act::Put { key, value, .. } = act else {
                panic!("only keys are written: {act:?}");
            };
            assert_eq!(key, value, "each holds its name");
            (moment, String::from_utf8(key).unwrap())
        })
    });
    entries.collect()
}

/// The entry after which it knows what changed, when it does not know all after
/// that at `after`.
fn known_since(machine: &ShardMachine, after: u64) -> Option<u64> {
    match history(machine, after) {
        History::Forgotten(since) => Some(since.nanos().div_euclid(1_000_000)),
        History::Changed { .. } | History::Unkept | _ => None,
    }
}

fn keys(of: &[(u64, &str)]) -> Vec<(u64, String)> {
    of.iter()
        .map(|(at, key)| (*at, (*key).to_owned()))
        .collect()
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
        let without = Replica::new(medium);
        let mut plain = without.open();
        apply(&mut plain, 1, put("a"));
        assert_eq!(history(&plain, 0), History::Unkept);
        let replica = Replica::new(medium);
        let mut machine = recorded(&replica);
        assert_eq!(known_since(&machine, 1), Some(2));
        let all = [(3, "c"), (4, "d"), (5, "e")];
        assert_eq!(written(&machine, 2), keys(&all));
        assert_eq!(written(&machine, 4), keys(&[(5, "e")]));
        apply(&mut machine, 7, record(Recording::Nothing));
        assert_eq!(history(&machine, 0), History::Unkept);
        apply(&mut machine, 8, put("f"));
        apply(&mut machine, 9, record(Recording::Changes));
        assert_eq!(known_since(&machine, 7), Some(9), "it is kept anew");
    }
}

/// What `command`, the entry after the one at `last`, is kept to have done.
fn told(machine: &mut ShardMachine, last: u64, command: Command) -> Vec<Act> {
    let index = last.checked_add(1).unwrap();
    apply(machine, index, command);
    apply(machine, index.checked_add(1).unwrap(), Command::Tick);
    let History::Changed { mut changes, .. } = history(machine, last) else {
        panic!("changes are kept");
    };
    assert_eq!(changes.entries.len(), 1, "that alone");
    changes.entries.pop().unwrap().acts
}

/// What a vertex has lies in the graph and in its record: a change of either
/// tells both.
#[test]
fn a_change_of_a_vertex_tells_all_it_has() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = recorded(&replica);
    let vertex = GlobalVertexId::from_bits(3 << 32).unwrap();
    let label = NodeLabel::new(5);
    let add = Change::AddNode {
        vgp: vertex.vgp(),
        labels: vec![label],
    };
    let added = told(&mut machine, 6, Command::Graph(add));
    let changed = |acts: &[Act], labels: &[NodeLabel]| match acts {
        [others @ .., Act::Graph(Deed::Changed(row))] if row.vertex == vertex => {
            assert_eq!(row.labels, labels);
            assert_eq!(row.values, []);
            others.to_vec()
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(changed(&added, &[label]), [], "it has no record");

    let key = group::record(vertex);
    let index = [&key[..6], b"I"].concat();
    let write = WriteBatch::new().put(key.as_slice(), "all").put(index, "");
    let written = told(&mut machine, 8, Command::Kv(write));
    let put = Act::Put {
        key,
        value: b"all".to_vec(),
        lifetime: Lifetime::Lasting,
    };
    assert_eq!(changed(&written, &[label]), std::slice::from_ref(&put));

    let unlabel = Change::RemoveNodeLabel { vertex, label };
    let unlabeled = told(&mut machine, 10, Command::Graph(unlabel));
    assert_eq!(changed(&unlabeled, &[]), [put]);

    let remove = Command::Graph(Change::RemoveNode(vertex));
    assert_eq!(
        told(&mut machine, 12, remove),
        [Act::Graph(Deed::Gone(vertex))]
    );
}

/// A replica that starts again from what it stored last applies the entries
/// after it again.
#[test]
fn nothing_is_lost_or_told_twice_by_a_restart() {
    for medium in [Keys::InMemory, Keys::InPages] {
        let replica = Replica::new(medium);
        let mut before = recorded(&replica);
        let _image = before.image(Index::new(6)).unwrap();
        apply(&mut before, 7, put("g"));
        drop(before);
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
    let mut before = recorded(&replica);
    let _image = before.image(Index::new(6)).unwrap();
    drop(before);
    for file in std::fs::read_dir(&changes).unwrap() {
        std::fs::write(file.unwrap().path(), b"nothing of ours").unwrap();
    }
    let mut machine = replica.open();
    apply(&mut machine, 7, put("g"));
    apply(&mut machine, 8, Command::Tick);
    assert_eq!(known_since(&machine, 5), Some(6));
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
        assert_eq!(
            known_since(&target, 2),
            Some(6),
            "it knows not what d and e did"
        );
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
