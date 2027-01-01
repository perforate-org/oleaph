//! Apps that carry a query engine: the small one `tests/asking-guest` builds,
//! which tells what the host answered it.

use lara_graph::NodeLabel;
use oleaph_codec::{Order, Reader};
use oleaph_crypto::Principal;
use oleaph_data::edge_index_partition;
use oleaph_gql::{Allowed, Extent, Granting, Mark, Permit, RecordOf, Right, Selected, Whom};
use oleaph_grants::Grants;
use oleaph_graph::{Answer, Applied, Change, Ends, Found, GlobalVertexId, GraphRead, Vgp, found};
use oleaph_shard::ShardState;
use oleaph_storage::{
    AppName, Call, Caller, Command, Digest, Install, Outcome, Sizes, Version, WriteBatch, group,
};
use wasm_encoder::{ComponentSection as _, CustomSection};

use super::graph::{FRIEND, command, text};
use crate::components::{Components, carried};
use crate::{Limits, admit};

const ASKING: &[u8] = include_bytes!("../../tests/asking.wasm");
const ASKED: &[u8] = include_bytes!("../../tests/asked.wasm");

/// The app, with `data` in a custom section `name`.
fn with(name: &str, data: &[u8]) -> Vec<u8> {
    let mut app = ASKING.to_vec();
    let section = CustomSection {
        name: name.into(),
        data: data.into(),
    };
    section.append_to_component(&mut app);
    app
}

/// The app, carrying the engine.
pub(super) fn app() -> Vec<u8> {
    with("oleaph:gql", ASKED)
}

/// A call of `app` that asks each of `queries` of its engine.
fn asking_of(app: Vec<u8>, queries: &[Vec<u8>]) -> Call {
    Call::procedure(
        Digest::component(&app),
        Vec::new(),
        Vec::new(),
        queries.to_vec(),
    )
    .with_body(app)
}

/// As [`asking_of`], of the app that carries the engine.
pub(super) fn asking(queries: &[Vec<u8>]) -> Call {
    asking_of(app(), queries)
}

/// What `query` comes to on `state` at `version`.
pub(super) fn told(state: &mut ShardState, version: u64, query: Vec<u8>) -> Vec<u8> {
    let outcome = command(state, version, Command::Call(asking(&[query])));
    let Outcome::Called { reply, .. } = outcome else {
        panic!("{outcome:?}");
    };
    reply.into_bytes()
}

/// The query that makes `reads`.
pub(super) fn reads(reads: &[GraphRead]) -> Vec<u8> {
    let mut query = b"r".to_vec();
    for read in reads {
        read.encode(&mut query);
    }
    query
}

/// The query that asks for the records of `of`.
pub(super) fn records(of: &[(GlobalVertexId, u64)]) -> Vec<u8> {
    let of = of.iter();
    let of = of.flat_map(|(node, edge)| [node.to_bits().to_le_bytes(), edge.to_le_bytes()]);
    b"v".iter().copied().chain(of.flatten()).collect()
}

/// A vertex of `labels` more in `state` at each of `versions`.
pub(super) fn vertices(
    state: &mut ShardState,
    versions: std::ops::Range<u64>,
    labels: &[NodeLabel],
) -> Vec<GlobalVertexId> {
    let added = versions.map(|version| {
        let labels = labels.to_vec();
        let change = Change::AddNode {
            vgp: Vgp::new(1),
            labels,
        };
        let outcome = command(state, version, Command::Graph(change));
        let Outcome::Graphed {
            answer: Answer::Applied(Applied::Added(vertex)),
            ..
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        vertex
    });
    added.collect()
}

#[test]
fn a_call_asks_one_instance_of_the_engine_its_app_carries() {
    let mut state = ShardState::default();
    let asked = asking(&[b"one".to_vec(), b"two".to_vec()]);
    let outcome = command(&mut state, 1, Command::Call(asked));
    assert_eq!(text(&outcome), "1 one\n2 two");
    let again = command(&mut state, 2, Command::Call(asking(&[b"one".to_vec()])));
    assert_eq!(text(&again), "1 one", "another call has another");
    assert_eq!(told(&mut state, 3, Vec::new()), b"nothing asked");
}

#[test]
fn the_engine_is_told_the_time_of_the_call() {
    let mut state = ShardState::default();
    for (version, nanos) in [(3, "3000000"), (4, "4000000")] {
        let told = told(&mut state, version, b"w".to_vec());
        assert_eq!(told, nanos.as_bytes());
    }
}

#[test]
fn an_app_that_carries_what_is_no_engine_does_not_run() {
    let engine = wasmtime::Engine::new(&Limits::default().config()).unwrap();
    let components = Components::new(&engine).unwrap();
    let runs = |app: &[u8]| components.get(Digest::component(app), app).is_ok();
    assert!(runs(&app()));
    assert!(!runs(&with("oleaph:gql", ASKING)), "one that answers none");
    assert!(!runs(&with("oleaph:gql", b"none")), "nor is this one");
}

#[test]
fn an_app_that_carries_no_engine_is_told_so_when_it_asks() {
    let mut state = ShardState::default();
    for ([first, next], app) in [
        ([1, 2], ASKING.to_vec()),
        ([3, 4], with("oleaph:sql", ASKED)),
    ] {
        let silent = asking_of(app.clone(), &[]);
        assert_eq!(text(&command(&mut state, first, Command::Call(silent))), "");
        let asked = asking_of(app, &[b"one".to_vec()]);
        let outcome = command(&mut state, next, Command::Call(asked));
        assert_eq!(
            text(&outcome),
            "the app carries no engine that answers GQL or SQL"
        );
    }
}

#[test]
fn the_engine_an_app_carries_is_within_its_spaces_sizes() {
    assert_eq!(carried(ASKING), None);
    assert_eq!(carried(&app()), Some(ASKED));
    let most = |code: usize| format!("body 1000000 code {code} functions 5000 globals 100");
    let within = |body: &[u8], code| {
        let sizes: Sizes = most(code).parse().unwrap();
        admit::weigh(body, &sizes).is_ok()
    };
    let least = (0..ASKING.len())
        .find(|code| within(ASKING, *code))
        .unwrap();
    assert!(
        within(&with("else", ASKED), least),
        "none of what else it holds"
    );
    let large = with("oleaph:gql", include_bytes!("../../tests/guest.wasm"));
    assert!(!within(&large, least), "the engine has more code");
    assert!(within(&large, large.len()));
}

#[test]
fn an_engine_reads_the_names_and_the_records() {
    let mut state = ShardState::default();
    assert_eq!(told(&mut state, 1, b"c".to_vec()), b"None");
    let nodes = vertices(&mut state, 2..4, &[]);
    let [first, second] = [nodes[0], nodes[1]];
    let batch = WriteBatch::new()
        .put(group::catalog(), "\x01")
        .put(RecordOf::vertex(first).key(), "\x02")
        .put(RecordOf::key_beside(second, Some(7)), "\x03");
    let _put = command(&mut state, 4, Command::Kv(batch));
    assert_eq!(told(&mut state, 5, b"c".to_vec()), b"Some([1])");
    let of = [(first, u64::MAX), (second, u64::MAX), (second, 7)];
    assert_eq!(
        told(&mut state, 6, records(&of)),
        b"[Some([2]), None, Some([3])]"
    );
    assert_ne!(told(&mut state, 7, records(&[of[0]; 16])), b"crowded");
    assert_eq!(told(&mut state, 8, records(&[of[0]; 17])), b"crowded");
}

#[test]
fn an_engine_reads_the_graph_and_lists_its_nodes() {
    let mut state = ShardState::default();
    let (one, two) = (NodeLabel::new(1), NodeLabel::new(2));
    let nodes = vertices(&mut state, 1..3, &[one]);
    let last = vertices(&mut state, 3..4, &[two]);
    let bits = |listed: &[GlobalVertexId]| {
        let bits = listed.iter().map(|node| node.to_bits());
        format!("{:?}", bits.collect::<Vec<_>>()).into_bytes()
    };
    assert_eq!(told(&mut state, 4, b"n\x01\x00".to_vec()), bits(&nodes));
    let all = [&nodes[..], &last].concat();
    assert_eq!(told(&mut state, 5, b"n".to_vec()), bits(&all));
    let ends = Ends::new(nodes[0], FRIEND, nodes[1]);
    for version in 6..14 {
        let _linked = command(&mut state, version, Command::Graph(Change::AddEdge(ends)));
    }
    let labels = GraphRead::Labels(last[0]);
    let between = GraphRead::Between(ends);
    let found = told(&mut state, 14, reads(&[labels, between, between]));
    let mut found = Reader::new(&found);
    assert_eq!(found::decode(&mut found), Ok(Ok(Found::Labels(vec![two]))));
    let edges = Ok(Ok(Found::Between(vec![None; 8])));
    assert_eq!(
        [(); 2].map(|()| found::decode(&mut found)),
        [edges.clone(), edges]
    );
    assert_eq!(found.finish(), Ok(()));
    let crowded = b"crowded";
    assert_eq!(told(&mut state, 15, reads(&[between; 3])), crowded, "edges");
    assert_ne!(told(&mut state, 16, reads(&[labels; 16])), crowded);
    assert_eq!(told(&mut state, 17, reads(&[labels; 17])), crowded, "reads");
    assert_eq!(told(&mut state, 18, b"r\xff".to_vec()), b"declined");
}

/// The query for the entries in each of `stretches`.
fn entries(stretches: &[[&[u8]; 2]]) -> Vec<u8> {
    let keys = stretches.iter().flatten();
    let keys = keys.flat_map(|key| {
        let long = u8::try_from(key.len()).unwrap();
        std::iter::once(long).chain(key.iter().copied())
    });
    b"i".iter().copied().chain(keys).collect()
}

/// The query for so many entries in each of `pages` of partition 1, from the
/// last if so.
fn pages(pages: &[(u8, Order, [&[u8]; 2])]) -> Vec<u8> {
    let asked = pages.iter().flat_map(|(most, order, stretch)| {
        let last = if *order == Order::Descending { 0x80 } else { 0 };
        let keys = entries(&[*stretch]);
        std::iter::once(most | last).chain(keys.into_iter().skip(1))
    });
    b"p".iter().copied().chain(asked).collect()
}

#[test]
fn an_engine_reads_pages_of_the_indexes_of_a_partition_and_nothing_else() {
    let mut state = ShardState::default();
    let one = Vgp::new(1);
    let [first, second, third, past] = [1, 2, 3, 4].map(|index| edge_index_partition(1, index));
    let batch = WriteBatch::new()
        .put(first.clone(), "\x01")
        .put(second.clone(), "\x02")
        .put(third.clone(), "\x03");
    let _put = command(&mut state, 1, Command::Kv(batch));
    let told_of = |key: &[u8], value: u8| format!("({key:?}, [{value}])");
    let [a, b, c] = [(&first, 1), (&second, 2), (&third, 3)].map(|(key, n)| told_of(key, n));
    let all: [&[u8]; 2] = [&first, &past];
    let (up, down) = (Order::Ascending, Order::Descending);
    let asked = [(2, up, all), (2, down, all), (9, up, all), (0, up, all)];
    let wanted = |mark: &str| {
        let found = [
            format!("{a}, {b}"),
            format!("{c}, {b}"),
            format!("{a}, {b}, {c}"),
            String::new(),
        ];
        let each = found.map(|found| format!("({mark}, [{found}])"));
        format!("[{}]", each.join(", "))
    };
    let unmarked = told(&mut state, 2, pages(&asked));
    assert_eq!(String::from_utf8_lossy(&unmarked), wanted("None"));
    let mark = WriteBatch::new()
        .put(Mark::key(one), "\x07")
        .put(Mark::read_key(), "\x08");
    let put = command(&mut state, 3, Command::Kv(mark));
    assert_eq!(put, Outcome::Committed(Version::new(3)));
    let marked = told(&mut state, 4, pages(&asked));
    assert_eq!(String::from_utf8_lossy(&marked), wanted("Some([7])"));
    assert_eq!(told(&mut state, 5, pages(&[])), b"[]");
    let elsewhere = edge_index_partition(2, 1);
    let outside = pages(&[(1, up, all), (1, up, [&first, &elsewhere])]);
    assert_eq!(told(&mut state, 6, outside), b"declined");
    let anywhere = pages(&[(0, up, [&first, &elsewhere]), (0, up, [&[], &[]])]);
    let marks = told(&mut state, 7, anywhere);
    assert_eq!(marks, b"[(Some([7]), []), (Some([7]), [])]");
    let more = told(&mut state, 8, pages(&[(9, up, all); 6]));
    assert_eq!(more, b"crowded", "eighteen of them");
    let most = told(&mut state, 9, pages(&[(9, up, all); 5]));
    assert_ne!(most, b"crowded", "the mark is none of the fifteen");
    let nothing = (0, up, all);
    assert_ne!(told(&mut state, 10, pages(&[nothing; 16])), b"crowded");
    assert_eq!(told(&mut state, 11, pages(&[nothing; 17])), b"crowded");
}

#[test]
fn an_engine_reads_the_entries_of_indexes_and_nothing_else() {
    let mut state = ShardState::default();
    let [first, second, past] = [&b"\xFF\xFFX1"[..], b"\xFF\xFFX2", b"\xFF\xFFY"];
    let batch = WriteBatch::new().put(first, "\x01").put(second, "\x02");
    let _put = command(&mut state, 1, Command::Kv(batch));
    let told_of = |key: &[u8], value: u8| format!("({key:?}, [{value}])");
    let [one, two] = [told_of(first, 1), told_of(second, 2)];
    let all = entries(&[[first, second], [second, past]]);
    let wanted = format!("None [[{one}], [{two}]]");
    assert_eq!(told(&mut state, 2, all), wanted.as_bytes());
    let mark = WriteBatch::new().put(Mark::read_key(), "\x03");
    let marked = command(&mut state, 3, Command::Kv(mark));
    assert_eq!(marked, Outcome::Committed(Version::new(3)));
    assert_eq!(told(&mut state, 4, entries(&[])), b"Some([3]) []");
    let key = Mark::read_key();
    let elsewhere = entries(&[[&key, past]]);
    assert_eq!(told(&mut state, 5, elsewhere), b"declined");
    let whole = entries(&[[first, past]; 8]);
    assert_ne!(told(&mut state, 6, whole), b"crowded", "as many as may be");
    let more = entries(&[[first, past]; 9]);
    assert_eq!(told(&mut state, 7, more), b"crowded", "two more");
    let nothing: [&[u8]; 2] = [b"\xFF\xFFX3", past];
    assert_ne!(told(&mut state, 8, entries(&[nothing; 16])), b"crowded");
    assert_eq!(told(&mut state, 9, entries(&[nothing; 17])), b"crowded");
}

#[test]
fn an_engine_is_told_what_the_caller_may_see_and_of_nobody_else() {
    let mut state = ShardState::default();
    let asking: AppName = "asking".parse().unwrap();
    for (version, install) in [
        (
            1,
            Install::App {
                app: asking.clone(),
                body: app(),
            },
        ),
        (
            2,
            Install::Grants {
                app: asking.clone(),
                grants: "read-graph".parse().unwrap(),
            },
        ),
    ] {
        let _installed = command(&mut state, version, Command::Install(install));
    }
    let told_to = |on: &mut ShardState, version, caller| {
        let asked = vec![b"g".to_vec()];
        let call = Call::app(asking.clone(), "".into(), Vec::new(), asked).by(caller);
        text(&command(on, version, Command::Call(call)))
    };
    let ann = Principal::from_bytes(&[1]).unwrap();
    assert_eq!(
        told_to(&mut state, 3, Caller::Principal(ann)),
        "None",
        "all there is"
    );

    let permits = |right| vec![Permit::new(Selected::AllNodes, right)];
    let granted = [
        (Whom::Everyone, Right::See),
        (Whom::Principal(ann.to_string()), Right::Read(Extent::All)),
    ];
    let granted = granted.into_iter().map(|(to, right)| Granting::Grant {
        to,
        permits: permits(right),
    });
    let grants = granted.fold(Grants::default(), |grants, grant| {
        grants.after(&grant).unwrap()
    });
    let kept = grants.encode().unwrap().unwrap();
    let keep = |on: &mut ShardState, version, record: &[u8]| {
        let batch = WriteBatch::new().put(group::grants(), record);
        let _put = command(on, version, Command::Kv(batch));
    };
    keep(&mut state, 4, &kept);
    let allowed = |rights: &[Right]| {
        let permits = rights.iter().cloned().flat_map(permits);
        let mut out = Vec::new();
        permits.collect::<Allowed>().encode(&mut out).unwrap();
        format!("{:?}", Some(out))
    };
    let everyone = allowed(&[Right::See]);
    let own = allowed(&[Right::See, Right::Read(Extent::All)]);
    let other = Principal::from_bytes(&[2]).unwrap();
    assert_eq!(told_to(&mut state, 5, Caller::Principal(ann)), own);
    assert_eq!(told_to(&mut state, 6, Caller::Principal(other)), everyone);
    assert_eq!(told_to(&mut state, 7, Caller::Anonymous), everyone);
    assert_eq!(told_to(&mut state, 8, Caller::Shard), everyone);

    keep(&mut state, 9, b"none");
    assert_eq!(told_to(&mut state, 10, Caller::Anonymous), "declined");
}
