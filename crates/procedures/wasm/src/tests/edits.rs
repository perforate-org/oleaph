//! What the host makes of what an engine says a query wrote.

use std::collections::BTreeSet;

use lara_graph::{EdgeLabel, NodeId, NodeLabel};
use oleaph_codec::Reader;
use oleaph_data::{PropertyId, Record, Value as _};
use oleaph_gql::{
    Catalog, Definition, Mark, Name, Named, Parsed, Phase, RecordOf, Sharing, TableChange, Text,
    Unfit, Value,
};
use oleaph_graph::{Ends, Found, GHOST, GlobalVertexId, GraphRead, Vgp, found};
use oleaph_shard::{Applied, ShardState};
use oleaph_storage::{
    Abort, Access, Command, Deadline, Outcome, Sure as _, Version, WriteBatch, group,
};

use super::call;
use super::engine::{asking, reads, records, told, vertices};
use super::graph::{command, text};

/// The kinds of what an outline says, in the order it does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Added,
    Relabeled,
    Rewritten,
    Removed,
    Linked,
    Unlinked,
    Revised,
    Joined,
    Numbered,
}

const KINDS: [Kind; 9] = [
    Kind::Added,
    Kind::Relabeled,
    Kind::Rewritten,
    Kind::Removed,
    Kind::Linked,
    Kind::Unlinked,
    Kind::Revised,
    Kind::Joined,
    Kind::Numbered,
];

/// The query that makes the changes of the outline that says `all`.
fn outline(all: &[(Kind, Vec<u8>)]) -> Vec<u8> {
    let kinds = KINDS.into_iter().flat_map(|wanted| {
        let of = all.iter().filter(move |(kind, _)| *kind == wanted);
        let many = u32::try_from(of.clone().count()).unwrap().to_le_bytes();
        many.into_iter().chain(of.flat_map(|(_, one)| one.clone()))
    });
    b"m".iter().copied().chain(kinds).collect()
}

fn labels(labels: &[NodeLabel]) -> Vec<u8> {
    let many = u32::try_from(labels.len()).unwrap().to_le_bytes();
    let labels = labels.iter().flat_map(|label| label.id().to_le_bytes());
    many.into_iter().chain(labels).collect()
}

/// What keeps `value` under the first property, if there is one.
fn record(value: Option<i64>) -> Vec<u8> {
    let first = names().property(&name("model")).unwrap();
    let value = value.map(|value| (first, Value::Int64(value).to_binary_bytes().unwrap()));
    Record::of(value).unwrap().to_bytes()
}

fn sized(record: Vec<u8>) -> Vec<u8> {
    let many = u32::try_from(record.len()).unwrap().to_le_bytes();
    many.into_iter().chain(record).collect()
}

/// A node to add with `labels`, near `near`.
fn added(of: &[NodeLabel], value: Option<i64>, near: &[GlobalVertexId]) -> (Kind, Vec<u8>) {
    let many = u32::try_from(near.len()).unwrap().to_le_bytes();
    let near = near.iter().flat_map(|near| near.to_bits().to_le_bytes());
    let near = many.into_iter().chain(near).collect();
    let all = [labels(of), sized(record(value)), near];
    (Kind::Added, all.concat())
}

/// An edge to add.
fn linked(ends: Ends, value: Option<i64>) -> (Kind, Vec<u8>) {
    let mut out = Vec::new();
    ends.encode(&mut out);
    out.extend(sized(record(value)));
    (Kind::Linked, out)
}

fn removed(vertex: GlobalVertexId) -> (Kind, Vec<u8>) {
    (Kind::Removed, vertex.to_bits().to_le_bytes().to_vec())
}

/// That `keep` is `other` too.
fn joined(keep: GlobalVertexId, other: GlobalVertexId) -> (Kind, Vec<u8>) {
    let both = [keep, other].map(|vertex| vertex.to_bits().to_le_bytes());
    (Kind::Joined, both.concat())
}

fn relabeled(vertex: GlobalVertexId, of: &[NodeLabel]) -> (Kind, Vec<u8>) {
    let vertex = vertex.to_bits().to_le_bytes().to_vec();
    (Kind::Relabeled, [vertex, labels(of)].concat())
}

/// The `nth` node that an outline adds.
fn new(nth: u32) -> GlobalVertexId {
    GlobalVertexId::new(Vgp::NOWHERE, NodeId::new(nth))
}

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

/// The names of a label of nodes, one of edges, and a property.
fn names() -> Catalog {
    let names = [
        Named::NodeLabel(name("Robot")),
        Named::EdgeLabel(name("MADE")),
        Named::Property(name("model")),
    ];
    Catalog::default().learn(&names).unwrap()
}

fn robot() -> NodeLabel {
    names().node_label(&name("Robot")).unwrap()
}

fn made() -> EdgeLabel {
    names().edge_label(&name("MADE")).unwrap()
}

/// [`names`], and an index by which no two robots are of one model.
fn unique() -> Catalog {
    let model: PropertyId = names().property(&name("model")).unwrap();
    let index = names().index(&name("models"), (robot(), model), Sharing::One);
    let (catalog, id) = index.unwrap();
    catalog.advance(id, Phase::Ready).unwrap()
}

/// [`names`], and a table whose rows are numbered: what tells the sequence.
fn numbered() -> (Catalog, Vec<u8>) {
    let made = "CREATE TABLE \"Robot\" (model BIGSERIAL)";
    let Err(Unfit::Defining(defining)) = Parsed::of(&Text::sql(made)) else {
        panic!("a table");
    };
    let definition = Definition::of(&defining, &names()).unwrap();
    let TableChange::Make(rows, table, _) = definition
        .pieces()
        .next()
        .unwrap()
        .change(&names())
        .unwrap()
    else {
        panic!("a new table");
    };
    let catalog = names().declare(rows, &table).unwrap();
    let column = &catalog.table(rows).unwrap().columns()[0];
    let sequence = column.sequence(rows).unwrap().name();
    (catalog, sequence)
}

/// A shard that keeps `catalog`, as of version 1.
fn shard(catalog: &Catalog) -> ShardState {
    let mut state = ShardState::default();
    let batch = WriteBatch::new().put(group::catalog(), catalog.encode().unwrap());
    let _put = command(&mut state, 1, Command::Kv(batch));
    state
}

/// The nodes that `told` says were placed.
fn placed(told: &[u8]) -> Vec<GlobalVertexId> {
    let told = String::from_utf8(told.to_vec()).unwrap();
    let listed = told
        .strip_prefix('[')
        .and_then(|told| told.strip_suffix(']'));
    let listed = listed.unwrap_or_else(|| panic!("{told}")).split(", ");
    let listed = listed.filter(|bits| !bits.is_empty());
    listed
        .map(|bits| GlobalVertexId::from_bits(bits.parse().unwrap()).unwrap())
        .collect()
}

/// The values that the edges between `ends` carry, at `version`.
fn between(state: &mut ShardState, version: u64, ends: Ends) -> Vec<u64> {
    let told = told(state, version, reads(&[GraphRead::Between(ends)]));
    let Ok(Ok(Found::Between(values))) = found::decode(&mut Reader::new(&told)) else {
        panic!("{told:?}");
    };
    let numbers = values.into_iter().map(|value| value.unwrap().read::<u64>());
    numbers.map(Option::unwrap).collect()
}

/// The edges with properties that lead between `ends`.
fn kept(ends: Ends) -> Ends {
    let label = EdgeLabel::new(ends.label().id() | 1);
    Ends::new(ends.from(), label, ends.to())
}

#[test]
fn names_are_learnt_once_by_whom_may_write() {
    let mut state = ShardState::default();
    let robot = b"lRobot".to_vec();
    let query = asking(std::slice::from_ref(&robot)).with_access(Access::Read);
    let refused = command(&mut state, 1, Command::Call(query));
    assert_eq!(text(&refused), "read-only");
    assert_eq!(told(&mut state, 2, b"c".to_vec()), b"None");
    assert_eq!(told(&mut state, 3, robot.clone()), b"learnt");
    let held = |named| {
        let catalog = Catalog::default().learn(&[named]).unwrap();
        format!("Some({:?})", catalog.encode().unwrap()).into_bytes()
    };
    let known = held(Named::NodeLabel(name("Robot")));
    assert_eq!(told(&mut state, 4, b"c".to_vec()), known);
    assert_eq!(told(&mut state, 5, robot), b"learnt", "known already");
    assert_eq!(told(&mut state, 6, b"c".to_vec()), known);
    assert_eq!(told(&mut state, 7, b"l".to_vec()), b"declined", "no name");
    let mut other = ShardState::default();
    assert_eq!(told(&mut other, 1, b"eMADE".to_vec()), b"learnt");
    let made = held(Named::EdgeLabel(name("MADE")));
    assert_eq!(told(&mut other, 2, b"c".to_vec()), made);
}

#[test]
fn rows_are_given_the_numbers_of_their_table_once() {
    let (catalog, sequence) = numbered();
    let mut state = shard(&catalog);
    let some = |count: u8, of: &[u8]| [&[b'q', count], of].concat();
    let query = asking(&[some(3, &sequence)]).with_access(Access::Read);
    let refused = command(&mut state, 2, Command::Call(query));
    assert_eq!(text(&refused), "read-only");
    assert_eq!(told(&mut state, 3, some(3, &sequence[1..])), b"missing");
    assert_eq!(told(&mut state, 4, some(3, &sequence)), b"3");
    let twice = asking(&[some(2, &sequence), some(1, &sequence)]);
    let taken = command(&mut state, 5, Command::Call(twice));
    assert_eq!(text(&taken), "5\n6");
    for (version, held, why) in [
        (6, i64::MAX.to_string(), "full"),
        (8, "x".into(), "declined"),
    ] {
        let batch = WriteBatch::new().put(group::numbers(&sequence), held.into_bytes());
        let _put = command(&mut state, version, Command::Kv(batch));
        let none = told(&mut state, version + 1, some(1, &sequence));
        assert_eq!(none, why.as_bytes());
    }
}

#[test]
fn a_sequence_goes_on_from_the_number_that_a_call_sets_it_to() {
    let (catalog, sequence) = numbered();
    let mut state = shard(&catalog);
    let set = |number: u8, of: &[u8]| [&[b's', number], of].concat();
    let query = asking(&[set(40, &sequence)]).with_access(Access::Read);
    let refused = command(&mut state, 2, Command::Call(query));
    assert_eq!(text(&refused), "read-only");
    assert_eq!(told(&mut state, 3, set(40, &sequence[1..])), b"missing");
    assert_eq!(told(&mut state, 4, set(0, &sequence)), b"full");
    assert_eq!(told(&mut state, 5, set(40, &sequence)), b"set");
    let next = [&[b'q', 1], &*sequence].concat();
    assert_eq!(told(&mut state, 6, next), b"41");
}

//= docs/apps.md#oleaph-apps
//# A call that writes runs on every replica alike, as part of applying the
//# write.
#[test]
fn a_call_draws_the_same_for_whoever_runs_it_and_nothing_twice() {
    let draws = |version| {
        let query = asking(&[b"d".to_vec(), b"d".to_vec()]);
        text(&command(
            &mut ShardState::default(),
            version,
            Command::Call(query),
        ))
    };
    let both = draws(1);
    assert_eq!(both, draws(1));
    let (first, second) = both.split_once('\n').unwrap();
    assert_eq!(first.split(',').count(), 32, "{first}");
    assert_ne!(first, second);
}

#[test]
fn the_same_call_of_a_component_by_its_digest_draws_apart_each_time() {
    let mut state = ShardState::default();
    let mut drawn = |version| {
        let query = asking(&[b"d".to_vec()]);
        text(&command(&mut state, version, Command::Call(query)))
    };
    assert_ne!(drawn(1), drawn(2), "at one moment");
}

#[test]
fn nodes_and_edges_come_and_go_with_what_they_keep() {
    let mut state = shard(&names());
    let query = outline(&[
        added(&[robot()], Some(7), &[]),
        added(&[robot()], None, &[]),
        linked(Ends::new(new(0), made(), new(1)), Some(8)),
    ]);
    let nodes = placed(&told(&mut state, 2, query));
    let [first, second] = nodes[..] else {
        panic!("{nodes:?}");
    };
    assert_eq!(placed(&told(&mut state, 3, b"n".to_vec())).len(), 2);
    let ends = Ends::new(first, made(), second);
    let [number] = between(&mut state, 4, kept(ends))[..] else {
        panic!("one edge");
    };
    let of = [(first, u64::MAX), (second, u64::MAX), (first, number)];
    let (node, edge) = (record(Some(7)), record(Some(8)));
    let kept_now = format!("[Some({node:?}), None, Some({edge:?})]");
    assert_eq!(told(&mut state, 5, records(&of)), kept_now.into_bytes());

    assert_eq!(told(&mut state, 6, outline(&[removed(first)])), b"[]");
    assert_eq!(placed(&told(&mut state, 7, b"n".to_vec())), [second]);
    let nothing = b"[None, None, None]";
    assert_eq!(told(&mut state, 8, records(&of)), nothing);
    let gone = told(&mut state, 9, outline(&[removed(first)]));
    assert_eq!(gone, b"missing");
}

/// What the procedure `named` of the guest that numbers its labels itself
/// says of `vertex`.
fn numbering(state: &mut ShardState, version: u64, named: &str, vertex: GlobalVertexId) -> String {
    let bits = vertex.to_bits();
    let node = format!("{}:{}", bits >> 32, bits & u64::from(u32::MAX));
    text(&command(
        state,
        version,
        Command::Call(call(named, &[], &[&node])),
    ))
}

#[test]
fn a_node_that_goes_by_its_number_takes_what_goes_by_names_with_it() {
    let mut state = shard(&unique());
    let query = outline(&[
        added(&[robot()], Some(7), &[]),
        added(&[], None, &[]),
        added(&[], Some(9), &[]),
        linked(Ends::new(new(0), made(), new(1)), Some(8)),
    ]);
    let nodes = placed(&told(&mut state, 2, query));
    let [robot_seven, maker, alone] = nodes[..] else {
        panic!("{nodes:?}");
    };
    // An edge alone tells that something goes by a name here.
    let mut other = state.clone();
    assert_eq!(numbering(&mut other, 3, "retire", maker), "gone");
    let many = |of: &ShardState| of.kv().len().sure();
    assert_eq!(many(&other) + 1, many(&state), "the record of the edge");
    for (version, node) in [(3, robot_seven), (5, maker), (7, alone)] {
        assert_eq!(numbering(&mut state, version, "retire", node), "gone");
        let again = numbering(&mut state, version + 1, "retire", node);
        assert_eq!(again, "refused: missing");
    }
    let keys = state.kv().iter().map(|entry| entry.sure().0.into_owned());
    let left = [group::catalog(), Mark::key(robot_seven.vgp())];
    assert_eq!(keys.collect::<Vec<_>>(), left, "no record and no entry");
    let another = outline(&[added(&[robot()], Some(7), &[])]);
    assert_eq!(placed(&told(&mut state, 9, another)).len(), 1, "free again");
}

#[test]
fn a_node_that_goes_by_its_number_becomes_another_with_what_goes_by_names() {
    let mut state = shard(&unique());
    let robot_seven = added(&[robot()], Some(7), &[]);
    let query = outline(&[
        robot_seven.clone(),
        added(&[], None, &[]),
        linked(Ends::new(new(0), made(), new(0)), Some(8)),
    ]);
    let nodes = placed(&told(&mut state, 2, query));
    let [other, keep] = nodes[..] else {
        panic!("{nodes:?}");
    };
    let join = outline(&[joined(keep, other)]);
    assert_eq!(told(&mut state, 3, join.clone()), b"[]");
    let [number] = between(&mut state, 4, kept(Ends::new(keep, made(), keep)))[..] else {
        panic!("one edge");
    };
    let of = [(keep, u64::MAX), (other, u64::MAX), (keep, number)];
    let (node, edge) = (record(Some(7)), record(Some(8)));
    let kept_now = format!("[Some({node:?}), None, Some({edge:?})]");
    assert_eq!(told(&mut state, 5, records(&of)), kept_now.into_bytes());
    let again = told(&mut state, 6, outline(&[robot_seven]));
    assert_eq!(again, b"taken", "its entry in the index is the other's");
    assert_eq!(told(&mut state, 7, join), b"missing");
}

#[test]
fn what_goes_by_a_name_is_not_changed_by_its_number() {
    let mut state = shard(&names());
    let nodes = placed(&told(
        &mut state,
        2,
        outline(&[added(&[robot()], None, &[])]),
    ));
    let refused = numbering(&mut state, 3, "meddle", nodes[0]);
    assert_eq!(refused, ["refused: reserved"; 7].join("\n"));
}

#[test]
fn only_a_call_that_writes_changes_what_an_outline_says() {
    let mut state = shard(&names());
    let one = outline(&[added(&[robot()], None, &[])]);
    let query = asking(std::slice::from_ref(&one)).with_access(Access::Read);
    let refused = command(&mut state, 2, Command::Call(query));
    assert_eq!(text(&refused), "read-only");
    assert_eq!(told(&mut state, 3, one[..9].to_vec()), b"declined", "cut");
    let unnamed = NodeLabel::new(robot().id() + 1);
    let unnamed = outline(&[added(&[unnamed], None, &[])]);
    assert_eq!(told(&mut state, 4, unnamed), b"declined");
    let many = |many| outline(&vec![added(&[robot()], None, &[]); many]);
    assert_eq!(told(&mut state, 5, many(17)), b"crowded");
    assert_eq!(told(&mut state, 6, b"n".to_vec()), b"[]", "none so far");
    assert_eq!(placed(&told(&mut state, 7, many(16))).len(), 16);
}

#[test]
fn a_value_that_only_one_may_have_is_not_given_twice() {
    let mut state = shard(&unique());
    let model = |model| added(&[robot()], Some(model), &[]);
    let twice = outline(&[model(7), model(7)]);
    assert_eq!(told(&mut state, 2, twice), b"taken", "at once");
    let nodes = placed(&told(&mut state, 3, outline(&[model(7), model(8)])));
    let more = outline(&[added(&[robot()], None, &[]), model(8)]);
    assert_eq!(told(&mut state, 4, more), b"taken", "another's");
    assert_eq!(placed(&told(&mut state, 5, b"n".to_vec())).len(), 2);
    let instead = outline(&[model(8), removed(nodes[1])]);
    assert_eq!(placed(&told(&mut state, 6, instead)).len(), 1, "given up");
}

#[test]
fn no_two_edges_go_by_one_number() {
    let mut state = shard(&names());
    let nodes = vertices(&mut state, 2..4, &[robot()]);
    let ends = Ends::new(nodes[0], made(), nodes[1]);
    let one = outline(&[linked(ends, Some(1))]);
    // The same again, in one call more often than numbers are drawn anew, and
    // in another at the same moment.
    for (version, many) in [(4, 9), (5, 1)] {
        let call = Command::Call(asking(&vec![one.clone(); many]));
        let (at, moment) = (Version::new(version), Deadline::from_millis(9));
        let applied = state.apply_noting(at, moment, call, |_| {}).sure();
        let Applied::Data(outcome) = applied else {
            panic!("{applied:?}");
        };
        assert_eq!(text(&outcome), vec!["[]"; many].join("\n"));
    }
    let mut numbers = between(&mut state, 6, kept(ends));
    let apart: BTreeSet<_> = numbers.iter().collect();
    assert_eq!((numbers.len(), apart.len()), (10, 10), "{numbers:?}");
    let of: Vec<_> = numbers.iter().map(|number| (nodes[0], *number)).collect();
    let held = format!("{:?}", vec![Some(record(Some(1))); 10]);
    assert_eq!(told(&mut state, 7, records(&of)), held.into_bytes());

    // One of them goes: that of its number.
    let mut gone = Vec::new();
    kept(ends).encode(&mut gone);
    gone.push(1);
    gone.extend_from_slice(&numbers.remove(2).to_le_bytes());
    let gone = outline(&[(Kind::Unlinked, gone)]);
    assert_eq!(told(&mut state, 8, gone), b"[]");
    assert_eq!(between(&mut state, 9, kept(ends)), numbers);
}

/// The nodes there are, once a call of `query` was stopped for `why`.
fn stopped(state: &mut ShardState, query: Vec<u8>, why: &Abort) -> Vec<GlobalVertexId> {
    let outcome = command(state, 8, Command::Call(asking(&[query])));
    assert_eq!(outcome, Outcome::Aborted(why.clone()));
    placed(&told(state, 9, b"n".to_vec()))
}

#[test]
fn a_change_that_fails_midway_undoes_the_call() {
    let mut state = shard(&names());
    let nodes = vertices(&mut state, 2..3, &[]);
    let query = outline(&[added(&[robot()], None, &[]), added(&[GHOST], None, &[])]);
    let why = Abort::Graph(oleaph_graph::Refusal::ReservedLabel);
    assert_eq!(stopped(&mut state, query, &why), nodes);
}

#[test]
fn a_call_that_knows_older_indexes_than_a_partition_is_run_again() {
    let mut state = shard(&names());
    let nodes = vertices(&mut state, 2..3, &[]);
    let mark = WriteBatch::new().put(Mark::key(nodes[0].vgp()), unique().mark().encode());
    let _put = command(&mut state, 3, Command::Kv(mark));
    for change in [
        relabeled(nodes[0], &[robot()]),
        added(&[robot()], None, &nodes),
    ] {
        let nodes_now = stopped(&mut state.clone(), outline(&[change]), &Abort::Redrawn);
        assert_eq!(nodes_now, nodes);
    }
}

#[test]
fn what_lies_beside_the_graph_is_known_as_such() {
    let vertex = GlobalVertexId::new(Vgp::new(3), NodeId::new(4));
    for key in [
        RecordOf::vertex(vertex).key(),
        RecordOf::key_beside(vertex, Some(5)),
        Mark::key(vertex.vgp()),
        group::catalog(),
        group::numbers(&numbered().1),
    ] {
        assert!(group::is_beside_graph(&key), "{key:?}");
    }
}
