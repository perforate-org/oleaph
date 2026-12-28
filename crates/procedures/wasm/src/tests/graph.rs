//! Procedures that read and change the graph of the shard they run on.

use lara_graph::{Direction, EdgeLabel};
use oleaph_graph::{
    Change, Ends, Found, GlobalVertexId, GraphRead, Neighbors, PropertyOf, PropertyValue,
};
use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{Abort, Access, Call, Command, Deadline, Outcome, Sure as _, Version};

use super::{at_moment, call, called, failed, interpreting};

pub(super) const FRIEND: EdgeLabel = EdgeLabel::new(0);

/// Applies `command` to `state` at `version`, which is its moment too.
pub(super) fn command(state: &mut ShardState, version: u64, command: Command) -> Outcome {
    interpreting();
    let (at, moment) = (Version::new(version), Deadline::from_millis(version));
    let applied = state.apply_noting(at, moment, command, |_| {}).sure();
    let Applied::Data(outcome) = applied else {
        panic!("{applied:?}");
    };
    outcome
}

fn apply(state: &mut ShardState, version: u64, call: Call) -> Outcome {
    command(state, version, Command::Call(call))
}

/// The text a call replied with.
pub(super) fn text(outcome: &Outcome) -> String {
    let Outcome::Called { reply, .. } = outcome else {
        panic!("{outcome:?}");
    };
    String::from_utf8(reply.clone().into_bytes()).unwrap()
}

/// The two players `befriend` adds to `state`, as they print, and what it
/// read of them.
fn befriend(state: &mut ShardState, version: u64) -> (String, String, String) {
    let said = text(&apply(state, version, call("befriend", &[], &[])));
    let mut words = said.splitn(3, ' ').map(str::to_owned);
    let mut word = || words.next().unwrap();
    (word(), word(), word())
}

/// The vertex that prints as `node`.
fn vertex(node: &str) -> GlobalVertexId {
    let (partition, number) = node.split_once(':').unwrap();
    let (partition, number): (u64, u64) = (partition.parse().unwrap(), number.parse().unwrap());
    GlobalVertexId::from_bits((partition << 32) | number).unwrap()
}

#[test]
fn a_procedure_reads_what_it_changed_and_the_shard_keeps_it() {
    let mut state = ShardState::default();
    let (a, b, read) = befriend(&mut state, 1);
    assert_eq!(
        read,
        "(true, true, false, 1, Some(4.5), true, Some(2), true)"
    );
    let friends = Neighbors::new(vertex(&a), FRIEND, Direction::Outgoing);
    assert_eq!(
        state.graph().read(&GraphRead::Neighbors(friends)),
        Ok(Found::Neighbors(vec![vertex(&b)])),
        "as a client reads it"
    );
    let level = PropertyOf::new(vertex(&b), oleaph_graph::AnyProperty::new(0));
    assert_eq!(
        state.graph().read(&oleaph_graph::Ask::read(level)),
        Ok(Found::Property(PropertyValue::of(&2_u32).ok())),
        "a value as a client gives it"
    );
    assert_eq!(
        text(&apply(&mut state, 2, call("level", &[], &[&b]))),
        "Some(2)",
        "the next call sees it"
    );
}

#[test]
fn a_procedure_takes_back_what_it_changed() {
    let mut state = ShardState::default();
    let (a, b, _) = befriend(&mut state, 1);
    assert_eq!(
        text(&apply(&mut state, 2, call("part", &[], &[&a, &b]))),
        "(true, false, Some(1), None, true, false, true, true) 0"
    );
    assert_eq!(
        apply(&mut state, 3, call("level", &[], &[&a])),
        at_moment(3, called(3, b"refused: missing")),
        "it is gone"
    );
}

#[test]
fn a_procedure_that_failed_leaves_the_graph_as_it_was() {
    let mut state = ShardState::default();
    let _players = befriend(&mut state, 1);
    let before = state.graph().clone();
    assert_eq!(
        apply(&mut state, 2, call("befriend-then-fail", &["k"], &[])),
        at_moment(2, failed(2, b"failed on purpose"))
    );
    assert_eq!(state.graph(), &before);
}

#[test]
fn a_procedure_is_told_why_the_graph_refused() {
    let mut state = ShardState::default();
    let (a, _, _) = befriend(&mut state, 1);
    let told = text(&apply(&mut state, 2, call("misuse", &[], &[&a])));
    let told: Vec<_> = told.lines().collect();
    assert_eq!(
        told,
        [
            "refused: missing",
            "refused: mistyped",
            "refused: unkept",
            "refused: reserved",
            "refused: mistyped",
            "fine",
        ]
    );
}

#[test]
fn a_query_reads_the_graph_and_is_refused_every_change() {
    let mut state = ShardState::default();
    let (a, _, _) = befriend(&mut state, 1);
    let before = state.graph().clone();
    let query = |procedure, args: &[&str]| call(procedure, &[], args).with_access(Access::Read);
    assert_eq!(
        text(&apply(&mut state, 2, query("level", &[&a]))),
        "Some(1)"
    );
    assert_eq!(
        text(&apply(&mut state, 3, query("befriend", &[]))),
        "refused: read-only"
    );
    assert_eq!(state.graph(), &before);
}

/// A read of a hub gives as many edges as one call reads, and no more: how
/// many there are it still tells.
#[test]
fn a_node_of_too_many_edges_is_crowded() {
    let mut state = ShardState::default();
    let (a, b, _) = befriend(&mut state, 1);
    let ends = Ends::new(vertex(&a), FRIEND, vertex(&b));
    let mut version = 1;
    let mut link = |held: &mut ShardState, more: u32| {
        for _ in 0..more {
            version += 1;
            let _linked = command(held, version, Command::Graph(Change::AddEdge(ends)));
        }
        version += 1;
        text(&apply(held, version, call("friends", &[], &[&a])))
    };
    assert_eq!(link(&mut state, 15), "16 16");
    assert_eq!(link(&mut state, 1), "17 refused: crowded");
}

/// Reads of many nodes at once find what each finds alone, in their order,
/// and no more edges between them than one call reads.
#[test]
fn many_nodes_are_read_at_once() {
    let mut state = ShardState::default();
    let (a, b, _) = befriend(&mut state, 1);
    let ends = Ends::new(vertex(&a), FRIEND, vertex(&b));
    for version in 2..9 {
        let _linked = command(&mut state, version, Command::Graph(Change::AddEdge(ends)));
    }
    let mut each = |version, players: &[&str]| {
        text(&apply(
            &mut state,
            version,
            call("friends-each", &[], players),
        ))
    };
    assert_eq!(each(9, &[&b, &a, &b]), "[0, 8, 0]");
    assert_eq!(each(10, &[&a, &a]), "[8, 8]");
    assert_eq!(each(11, &[&a, &a, &a]), "refused: crowded");
    assert_eq!(each(12, &[]), "[]");
}

#[test]
fn a_procedure_makes_one_node_of_two() {
    let mut state = ShardState::default();
    let (a, b, _) = befriend(&mut state, 1);
    let mut merge = |version| text(&apply(&mut state, version, call("merge", &[], &[&a, &b])));
    // The edge of one with itself is there still, and none that was between
    // the two is.
    assert_eq!(merge(2), "(true, true, Some(1), true)");
    assert_eq!(merge(3), "refused: missing", "it is gone");
}

#[test]
fn a_procedure_finds_and_changes_a_part_of_the_graph_alone() {
    let mut state = ShardState::default();
    let (a, b, _) = befriend(&mut state, 1);
    assert_eq!(
        text(&apply(&mut state, 2, call("grown", &[], &[&a, &b]))),
        "(true, true, 1, false, 0, Some(Refused(Missing)), Some(2), true, \
         Some(Refused(Missing)))\n\
         [Some(Outside), Some(Outside), Some(Outside), Some(Outside), Some(Outside), \
         Some(Refused(Missing)), Some(Refused(Missing)), Some(Refused(Missing))]\n\
         Some(Refused(Missing)) (false, false, Some(Outside), false, 0, 2, Some(6))"
    );
}

#[test]
fn a_procedure_closes_no_cycle() {
    let mut state = ShardState::default();
    let (a, b, _) = befriend(&mut state, 1);
    let (c, ..) = befriend(&mut state, 6);
    let mut lead = |version, [from, to]: [&str; 2]| {
        text(&apply(&mut state, version, call("lead", &[], &[from, to])))
    };
    assert_eq!(lead(7, [&b, &c]), "led");
    assert_eq!(lead(8, [&c, &a]), "refused: a cycle", "a, b, c and a");
    assert_eq!(lead(9, [&c, &c]), "refused: a cycle", "by itself");
    assert_eq!(lead(10, [&a, &c]), "led", "two ways there are no cycle");
}

/// The shortest path is found along the edges only.
#[test]
fn a_procedure_finds_how_far_nodes_are_apart() {
    let mut state = ShardState::default();
    let (a, b, _) = befriend(&mut state, 1);
    let mut apart =
        |version, players: &[&str]| text(&apply(&mut state, version, call("apart", &[], players)));
    assert_eq!(apart(2, &[&a, &b]), "Some(2)");
    assert_eq!(apart(3, &[&b, &a]), "None");
    assert_eq!(apart(4, &[&a, &a]), "Some(1)");
}

/// A call that reaches for a node another shard holds comes to nothing.
#[test]
fn a_procedure_that_reaches_past_its_shard_stops() {
    let mut state = ShardState::default();
    let (a, _, _) = befriend(&mut state, 1);
    let split = oleaph_shard::Split::new(
        oleaph_storage::group::Slot::new(0)
            .unwrap()
            .start()
            .to_vec(),
        oleaph_shard::ShardId::new(2),
        oleaph_shard::Epoch::ZERO,
    );
    let halves = state.split(&split, oleaph_storage::Memory::default());
    let (_halves, _right) = halves.sure().unwrap();
    assert_eq!(
        apply(&mut state, 2, call("level", &[], &[&a])),
        Outcome::Aborted(Abort::Ungraphed)
    );
}
