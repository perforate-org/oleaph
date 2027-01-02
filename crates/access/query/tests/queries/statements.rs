//! What a program asks of a graph without GQL.

use std::collections::BTreeMap;
use std::slice::from_ref;
use std::thread;

use oleaph_client::Snapshot;
use oleaph_gql::{Catalog, Hop, Statement, Way};
use oleaph_graph::GlobalVertexId;
use oleaph_query::{Name, Queries, Room, State, Text, Unanswered, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sdk::{Db, Direction, EdgeLabel, NodeId, Property};
use oleaph_sim::Cluster;
use openraft_rt_sim::SimRuntime;

use crate::edits::ask;
use crate::graph::{self, HERE, Node, cluster, name};

/// The rows that `statement` comes to.
async fn rows(cluster: &Cluster, statement: &Statement) -> Vec<Vec<Value>> {
    let (text, parameters) = statement.query();
    let answer = Queries::new(cluster)
        .ask(HERE, text.clone(), parameters)
        .await;
    let answer = answer.unwrap_or_else(|error| panic!("{text:?}: {error}"));
    let mut rows = answer.rows().to_vec();
    rows.sort_by_key(|row| format!("{row:?}"));
    rows
}

const fn id(node: GlobalVertexId) -> Value {
    Value::Uint64(node.to_bits())
}

/// How many `statement` says that it changed.
async fn count(cluster: &Cluster, statement: &Statement) -> i64 {
    let rows = rows(cluster, statement).await;
    let [row] = rows.as_slice() else {
        panic!("{rows:?}")
    };
    let [Value::Int64(count)] = row.as_slice() else {
        panic!("{row:?}")
    };
    *count
}

/// Properties of these values.
fn record<const N: usize>(fields: [(&str, Value); N]) -> BTreeMap<Name, Value> {
    fields.map(|(of, value)| (name(of), value)).into()
}

async fn add(
    cluster: &Cluster,
    labels: &[Name],
    properties: &BTreeMap<Name, Value>,
    near: &[GlobalVertexId],
) -> GlobalVertexId {
    let rows = rows(cluster, &Statement::add_node(labels, properties, near)).await;
    let [Value::Uint64(bits)] = rows[0].as_slice() else {
        panic!("{rows:?}")
    };
    GlobalVertexId::from_bits(*bits).unwrap()
}

fn text(text: &str) -> Value {
    Value::Text(text.to_owned())
}

/// Names that GQL has other uses for.
const ODD: [&str; 5] = ["MATCH", "a b", "`", "\\", "\\`}) DELETE n //\n"];

#[test]
fn a_node_is_what_a_program_makes_of_it() {
    SimRuntime::with_seed(81).block_on(async {
        let cluster = cluster(81).await;
        let person = name("Person");
        let odd = ODD.map(name);
        let labels: Vec<_> = odd.iter().chain([&person]).cloned().collect();
        let mut fields: BTreeMap<_, _> = odd.iter().cloned().zip((0..).map(Value::Int64)).collect();
        let _none = fields.insert(name("nothing"), Value::Null);
        let node = add(&cluster, &labels, &fields, &[]).await;
        let found = "MATCH (n:Person) RETURN ELEMENT_ID(n) AS id, n.`a b` AS one, n.nothing AS no";
        let row = vec![id(node), Value::Int64(1), Value::Null];
        assert_eq!(ask(&cluster, found).await, [row]);
        let shown = rows(&cluster, &Statement::nodes(&[node])).await;
        let [shown] = shown.as_slice() else {
            panic!("{shown:?}")
        };
        let shown = shown[1].to_string();
        for name in ODD {
            assert!(shown.contains(name), "{name} in {shown}");
        }

        let given = record([("a b", Value::Null), ("age", Value::Int64(7))]);
        assert_eq!(count(&cluster, &Statement::set(node, &given)).await, 1);
        let kept = "MATCH (n:Person) RETURN n.`a b` IS NULL AS gone, n.age AS age, n.`MATCH` AS m";
        let left = vec![Value::Bool(true), Value::Int64(7), Value::Int64(0)];
        assert_eq!(ask(&cluster, kept).await, [left]);
        assert_eq!(count(&cluster, &Statement::set(node, &record([]))).await, 1);

        let late = name("Late one");
        let both = [late.clone(), name("`")];
        let has_late = "MATCH (n:`Late one`) RETURN COUNT(*) AS n";
        for (change, has) in [
            (Statement::add_labels(node, &both), 1),
            (Statement::add_labels(node, &both), 1),
            (Statement::add_labels(node, &[]), 1),
            (Statement::remove_labels(node, &both), 0),
            (Statement::remove_labels(node, &both), 0),
        ] {
            assert_eq!(count(&cluster, &change).await, 1);
            assert_eq!(ask(&cluster, has_late).await, [[Value::Int64(has)]]);
        }
        let ticked = "MATCH (n:`\\``) RETURN COUNT(*) AS n";
        assert_eq!(ask(&cluster, ticked).await, [[Value::Int64(0)]]);
        for removed in [1, 0] {
            let remove = Statement::remove_node(node);
            assert_eq!(count(&cluster, &remove).await, removed);
        }
        assert_eq!(count(&cluster, &Statement::set(node, &given)).await, 0);
        let label = Statement::add_labels(node, &[late]);
        assert_eq!(count(&cluster, &label).await, 0);
        assert_eq!(rows(&cluster, &Statement::nodes(&[node])).await, [[]; 0]);
    });
}

#[test]
fn a_node_goes_near_those_a_program_says() {
    SimRuntime::with_seed(82).block_on(async {
        let cluster = cluster(82).await;
        let none = record([]);
        let nodes = [Node::default(), Node::default()];
        let nodes = graph::add(&cluster, &Catalog::default(), &nodes, &[]).await;
        let gone = add(&cluster, &[], &none, &[]).await;
        assert_eq!(count(&cluster, &Statement::remove_node(gone)).await, 1);
        let [one, two] = nodes.as_slice() else {
            panic!("{nodes:?}")
        };
        assert_ne!(one.vgp(), two.vgp());
        for (near, home) in [(vec![*one], one), (vec![gone, *one, *two, *two], two)] {
            let made = add(&cluster, &[], &none, &near).await;
            assert_eq!(made.vgp(), home.vgp());
        }
        let _anywhere = add(&cluster, &[], &none, &[gone]).await;
    });
}

/// How many nodes the path of each of `rows` has.
fn sizes(rows: &[Vec<Value>]) -> Vec<usize> {
    let sizes = rows.iter().filter_map(|row| {
        let Some(Value::Record(path)) = row.first() else {
            return None;
        };
        let (_, nodes) = path.iter().find(|(name, _)| name == "nodes")?;
        let Value::List(nodes) = nodes else {
            return None;
        };
        Some(nodes.len())
    });
    sizes.collect()
}

#[test]
fn a_shortest_path_is_found_by_the_edges_a_program_says() {
    SimRuntime::with_seed(86).block_on(async {
        let cluster = cluster(86).await;
        let mut nodes = Vec::new();
        for _ in 0..3 {
            nodes.push(add(&cluster, &[], &record([]), &[]).await);
        }
        let [a, b, c] = nodes.as_slice() else {
            panic!("{nodes:?}")
        };
        let [a, b, c] = [*a, *b, *c];
        let [knows, likes] = ["KNOWS", "li`kes"].map(name);
        for (ends, label) in [([a, b], &knows), ([b, c], &likes), ([c, a], &knows)] {
            let add = Statement::add_edge(ends, label, &record([]));
            assert_eq!(count(&cluster, &add).await, 1);
        }
        let hop = |way, labels: &[&Name]| Hop {
            labels: labels.iter().copied().cloned().collect(),
            way,
        };
        for (pair, along, wanted) in [
            ([a, c], hop(Way::Out, &[]), vec![3]),
            ([a, c], hop(Way::Out, &[&knows]), vec![]),
            ([a, c], hop(Way::Either, &[]), vec![2]),
            ([b, b], hop(Way::Out, &[&knows]), vec![1]),
            ([b, a], hop(Way::In, &[&knows]), vec![2]),
        ] {
            let paths = rows(&cluster, &Statement::shortest(pair, &along)).await;
            assert_eq!(sizes(&paths), wanted, "{pair:?} {along:?}");
        }
    });
}

#[test]
fn edges_are_what_a_program_makes_of_them() {
    SimRuntime::with_seed(83).block_on(async {
        let cluster = cluster(83).await;
        let mut nodes = Vec::new();
        for _ in 0..3 {
            nodes.push(add(&cluster, &[name("Person")], &record([]), &[]).await);
        }
        let [a, b, c] = nodes.as_slice() else {
            panic!("{nodes:?}")
        };
        let [a, b, c] = [*a, *b, *c];
        let [knows, likes] = ["KNOWS", "li`kes"].map(name);
        let since = record([("since", Value::Int64(2020)), ("why", text("work"))]);
        for (ends, label, properties) in [
            ([a, b], &knows, &since),
            ([a, b], &knows, &record([])),
            ([b, c], &likes, &record([])),
            ([c, a], &knows, &record([])),
        ] {
            let add = Statement::add_edge(ends, label, properties);
            assert_eq!(count(&cluster, &add).await, 1);
        }
        let hop = |way, labels: &[&Name]| Hop {
            labels: labels.iter().copied().cloned().collect(),
            way,
        };
        let sorted = |mut pairs: Vec<[Value; 2]>| {
            pairs.sort_by_key(|pair| format!("{pair:?}"));
            pairs
        };
        let ids =
            |pairs: &[[GlobalVertexId; 2]]| sorted(pairs.iter().map(|pair| pair.map(id)).collect());
        let out = hop(Way::Out, &[&knows]);
        let after = rows(&cluster, &Statement::neighbors(&[a, b, c], &out)).await;
        assert_eq!(after, ids(&[[a, b], [a, b], [c, a]]));
        let any = hop(Way::Either, &[]);
        let around = rows(&cluster, &Statement::neighbors(&[b], &any)).await;
        assert_eq!(around, ids(&[[b, a], [b, a], [b, c]]));
        let into = hop(Way::In, &[&knows, &likes]);
        let before = rows(&cluster, &Statement::neighbors(&[a, c], &into)).await;
        assert_eq!(before, ids(&[[a, c], [c, b]]));

        let degrees = rows(&cluster, &Statement::degrees(&[a, b, c], &out)).await;
        let wanted = sorted(vec![[id(a), Value::Int64(2)], [id(c), Value::Int64(1)]]);
        assert_eq!(degrees, wanted);
        let edges = rows(&cluster, &Statement::edges(&[a], &out)).await;
        assert_eq!(edges.len(), 2);
        let shown = edges.iter().map(|row| row[2].to_string());
        let dated = shown.filter(|edge| edge.contains("2020") && edge.contains("work"));
        assert_eq!(dated.count(), 1, "{edges:?}");

        for (pair, is_linked) in [
            ([a, b], true),
            ([b, a], false),
            ([c, a], true),
            ([b, c], false),
        ] {
            let linked = rows(&cluster, &Statement::linked(pair, &knows)).await;
            assert_eq!(linked.len(), usize::from(is_linked), "{pair:?}");
        }
        let hops = [out.clone(), hop(Way::Out, &[&likes])];
        let reached = rows(&cluster, &Statement::follow(&[a, b, c], &hops)).await;
        assert_eq!(reached, [[id(c)]]);
        let twice = rows(&cluster, &Statement::follow(&[a, c], from_ref(&any))).await;
        assert_eq!(twice.len(), 3, "each once: {twice:?}");
        let nowhere = rows(&cluster, &Statement::follow(&[a], &[])).await;
        assert_eq!(nowhere, [[id(a)]]);

        for removed in [2, 0] {
            let remove = Statement::remove_edges([a, b], &knows);
            assert_eq!(count(&cluster, &remove).await, removed);
        }
        let again = Statement::add_edge([a, b], &knows, &record([]));
        for _ in 0..2 {
            assert_eq!(count(&cluster, &again).await, 1);
        }
        let beside = rows(&cluster, &Statement::neighbors(&[b], &any))
            .await
            .len();
        let thinning = Statement::remove_node(b).thinning().unwrap();
        let thinned = count(&cluster, &thinning).await;
        assert_eq!(usize::try_from(thinned).unwrap(), beside, "all it has");
        assert_eq!(count(&cluster, &thinning).await, 0);
        assert_eq!(count(&cluster, &Statement::remove_node(c)).await, 1);
        let late = Statement::add_edge([a, c], &knows, &record([]));
        assert_eq!(count(&cluster, &late).await, 0);
        let left = rows(&cluster, &Statement::neighbors(&[a, b, c], &any)).await;
        assert_eq!(left, [[]; 0]);
    });
}

/// A `Hub` with an edge more to another node than go in two turns.
pub(crate) async fn crowd(cluster: &Cluster) -> [GlobalVertexId; 2] {
    let [hub, other] = ["Hub", "Other"].map(name);
    let hub = add(cluster, &[hub], &record([]), &[]).await;
    let other = add(cluster, &[other], &record([]), &[hub]).await;
    let likes = Statement::add_edge([hub, other], &name("LIKES"), &record([]));
    assert_eq!(count(cluster, &likes).await, 1, "both are there");
    let [from, to] = [hub, other].map(|vertex| {
        let [_, _, _, _, number @ ..] = vertex.to_bits().to_be_bytes();
        NodeId::new(vertex.vgp().get(), u32::from_be_bytes(number))
    });
    let met = EdgeLabel::new(1);
    let more = std::iter::repeat_n((from, to, met), 1 << 15);
    let graph = Db::new(cluster).graph(HERE);
    graph.extend_with_edges(more).await.unwrap();
    [hub, other]
}

/// A node with more edges than go at once goes all the same when a program
/// says so, and a query that would remove it changes nothing.
#[test]
fn a_node_with_too_many_edges_goes_too() {
    SimRuntime::with_seed(85).block_on(async {
        let cluster = cluster(85).await;
        let queries = Queries::new(&cluster);
        let [hub, other] = crowd(&cluster).await;
        let likes = Statement::add_edge([hub, other], &name("LIKES"), &record([]));
        assert!(likes.thinning().is_none(), "it removes no node");

        let query = "MATCH (n:Hub) DETACH DELETE n";
        let refused = queries.gql(HERE, query, &BTreeMap::new()).await;
        assert!(refused.is_err(), "{refused:?}");
        let linked = "MATCH (:Hub)-[e]->() RETURN COUNT(*) AS count";
        let edges = i64::from((1 << 15) + 1);
        assert_eq!(ask(&cluster, linked).await, [[Value::Int64(edges)]]);

        let remove = Statement::remove_node(hub);
        for removed in [1, 0] {
            let answer = queries.answer(HERE, &remove).await.unwrap();
            assert_eq!(answer.rows(), [[Value::Int64(removed)]]);
        }
        let left = "MATCH (n) RETURN COUNT(*) AS count";
        assert_eq!(ask(&cluster, left).await, [[Value::Int64(1)]]);
        let gone = queries.answer(HERE, &likes).await;
        assert!(matches!(gone, Err(Unanswered::Missing(_))), "{gone:?}");
    });
}

/// Of edges that close a cycle together, one is refused, whoever adds them.
//= docs/queries.md#edges-that-close-no-cycle
//# It holds when two people add edges at once: if both together would close a
//# cycle, one of them fails.
#[test]
fn edges_that_are_to_close_no_cycle_close_none() {
    SimRuntime::with_seed(89).block_on(async {
        let cluster = cluster(89).await;
        let (has, none) = (name("HAS"), BTreeMap::new());
        let mut nodes = Vec::new();
        for _ in 0..4 {
            nodes.push(add(&cluster, &[], &none, &[]).await);
        }
        let queries = Queries::new(&cluster);
        let added = async |from: usize, to: usize| {
            let ends = [nodes[from], nodes[to]];
            let statement = Statement::add_edge_acyclic(ends, &has, &none);
            queries.answer(HERE, &statement).await.map(|_added| ())
        };
        added(0, 1).await.unwrap();
        for [from, to] in [[1, 0], [2, 2]] {
            let refused = added(from, to).await.unwrap_err();
            assert_eq!(refused.to_string(), "the edge would close a cycle");
        }
        for _ in 0..8 {
            let (there, back) = tokio::join!(added(1, 2), added(2, 0));
            assert!(there.is_ok() != back.is_ok(), "{there:?} {back:?}");
            let [from, to] = if there.is_ok() { [1, 2] } else { [2, 0] };
            let gone = Statement::remove_edges([nodes[from], nodes[to]], &has);
            assert_eq!(count(&cluster, &gone).await, 1);
        }
        let gone = Statement::remove_node(nodes[3]);
        assert_eq!(count(&cluster, &gone).await, 1);
        let missing = added(3, 0).await.unwrap_err();
        assert!(matches!(missing, Unanswered::Missing(_)), "{missing}");
    });
}

/// The way back is looked for in a query, before the edge is added.
//= docs/queries.md#edges-that-close-no-cycle
//# ```text
//# MATCH (f:Folder {name: 'Photos'}), (g:Folder {name: 'Trips'})
//# OPTIONAL MATCH back = ANY SHORTEST (g)-[:CONTAINS]->*(f)
//# FILTER back IS NULL
//# INSERT (f)-[:CONTAINS]->(g)
//# ```
#[test]
fn a_query_adds_no_edge_where_there_is_a_way_back() {
    SimRuntime::with_seed(97).block_on(async {
        let cluster = cluster(97).await;
        let made = "INSERT (:Folder {name: 'Photos'}), (:Folder {name: 'Trips'})";
        let _made = ask(&cluster, made).await;
        let into = |outer: &str, inner: &str, then: &str| {
            format!(
                "MATCH (f:Folder {{name: '{outer}'}}), (g:Folder {{name: '{inner}'}}) \
                 OPTIONAL MATCH back = ANY SHORTEST (g)-[:CONTAINS]->*(f) \
                 {then} INSERT (f)-[:CONTAINS]->(g)"
            )
        };
        let edges = "MATCH ()-[:CONTAINS]->() RETURN COUNT(*) AS count";
        for (outer, inner, held) in [("Photos", "Trips", 1), ("Trips", "Photos", 1)] {
            let _added = ask(&cluster, &into(outer, inner, "FILTER back IS NULL")).await;
            assert_eq!(ask(&cluster, edges).await, [[Value::Int64(held)]]);
        }
        let refusing = into("Trips", "Photos", "CALL refuse_cycle(back)");
        let queries = Queries::new(&cluster);
        let refused = queries.gql(HERE, &refusing, &BTreeMap::new()).await;
        assert_eq!(
            refused.unwrap_err().to_string(),
            "the edge would close a cycle"
        );
    });
}

/// What no query sees goes along with what it does see: what edges carry under
/// labels that a program numbered, and its properties of nodes.
#[test]
fn a_node_becomes_another_with_what_only_a_program_knows_of() {
    SimRuntime::with_seed(88).block_on(async {
        let cluster = cluster(88).await;
        let queries = Queries::new(&cluster);
        let graph = Db::new(&cluster).graph(HERE);
        let met: EdgeLabel<u32> = EdgeLabel::new(1);
        let [size, height] = [1, 2].map(Property::<u32>::new);
        let mut nodes = Vec::new();
        for _ in 0..4 {
            nodes.push(graph.add_node().await.unwrap());
        }
        let [keep, other, third, friend] = nodes[..] else {
            panic!("{nodes:?}")
        };
        for (from, to, days) in [
            (other, friend, 9),
            (other, friend, 5),
            (other, friend, 5),
            (friend, other, 7),
            (third, other, 3),
            (third, third, 1),
            (keep, friend, 4),
        ] {
            graph
                .add_edge_with_value(from, to, met, days)
                .await
                .unwrap();
        }
        for (node, property, value) in [
            (keep, size, 1),
            (other, size, 2),
            (other, height, 3),
            (third, height, 4),
        ] {
            graph.set_property(node, property, value).await.unwrap();
        }

        let [keep_id, other_id, third_id] = [keep, other, third]
            .map(|node| Value::Uint64(u64::from(node.partition()) << 32 | u64::from(node.index())));
        // The second of them moves what the first one moved, and has not told
        // the graph of yet.
        let query = "MATCH (a), (b), (c) WHERE ELEMENT_ID(a) = $a AND ELEMENT_ID(b) = $b \
                     AND ELEMENT_ID(c) = $c CALL merge_nodes(b, c) CALL merge_nodes(a, b)";
        let given = BTreeMap::from([("a", keep_id), ("b", other_id), ("c", third_id)]);
        let given = given.into_iter().map(|(of, id)| (of.to_owned(), id));
        let _merged = queries.gql(HERE, query, &given.collect()).await.unwrap();

        let out = graph.edges_directed(keep, met, Direction::Outgoing);
        let mut out = out.await.unwrap();
        out.sort_unstable_by_key(|(_, days)| *days);
        assert_eq!(
            out,
            [
                (keep, 1),
                (friend, 4),
                (friend, 5),
                (friend, 5),
                (friend, 9)
            ]
        );
        let into = graph.edges_directed(friend, met, Direction::Outgoing);
        assert_eq!(into.await.unwrap(), [(keep, 7)]);
        assert_eq!(graph.property(keep, size).await.unwrap(), Some(1));
        assert_eq!(graph.property(keep, height).await.unwrap(), Some(3));
    });
}

/// A node with more edges than are moved at once becomes one with another all
/// the same when a program says so, and none of its edges is lost.
//= docs/queries.md#making-two-nodes-one
//# moves those of a larger node too, some at a time
#[test]
fn a_node_with_too_many_edges_becomes_another_too() {
    SimRuntime::with_seed(87).block_on(async {
        let cluster = cluster(87).await;
        let queries = Queries::new(&cluster);
        let [hub, other] = crowd(&cluster).await;
        let age = record([("age", Value::Int64(7))]);
        assert_eq!(count(&cluster, &Statement::set(hub, &age)).await, 1);
        let keep = add(&cluster, &[name("Keep")], &record([]), &[]).await;
        let link = Statement::add_edge([keep, hub], &name("LIKES"), &age);
        assert_eq!(count(&cluster, &link).await, 1);

        let query = "MATCH (a:Keep), (b:Hub) CALL merge_nodes(a, b)";
        let refused = queries.gql(HERE, query, &BTreeMap::new()).await;
        assert!(refused.is_err(), "{refused:?}");

        let merge = Statement::merge_nodes([keep, hub]);
        for merged in [1, 0] {
            let answer = queries.answer(HERE, &merge).await.unwrap();
            assert_eq!(answer.rows(), [[Value::Int64(merged)]]);
        }
        let left = "MATCH (a)-[e]->(b) RETURN ELEMENT_ID(a) AS a, ELEMENT_ID(b) AS b, a.age AS age, \
                    a IS LABELED Hub AS is, COUNT(*) AS count";
        let edges = Value::Int64((1 << 15) + 1);
        let row = vec![id(keep), id(other), Value::Int64(7), Value::Bool(true), edges];
        assert_eq!(ask(&cluster, left).await, [row]);
    });
}

#[test]
fn what_was_at_a_moment_stays_so() {
    SimRuntime::with_seed(84).block_on(async {
        let cluster = cluster(84).await;
        let queries = Queries::new(&cluster);
        let age = |age| record([("age", Value::Int64(age))]);
        let node = add(&cluster, &[name("Person")], &age(1), &[]).await;
        let then = Snapshot::now(&cluster, HERE).moment();
        assert_eq!(count(&cluster, &Statement::set(node, &age(2))).await, 1);
        let text = "MATCH (n:Person) RETURN n.age AS age";
        let given = BTreeMap::new();
        let was = queries
            .read_at((HERE, then), Text::gql(text), &given)
            .await
            .unwrap();
        assert_eq!(was.rows(), [vec![Value::Int64(1)]]);
        let is = queries.read(HERE, Text::gql(text), &given).await.unwrap();
        assert_eq!(is.rows(), [vec![Value::Int64(2)]]);
        let edit = queries
            .read_at((HERE, then), Text::gql("INSERT (:Person)"), &given)
            .await;
        assert!(edit.is_err());
    });
}

#[test]
fn statements_are_one_transaction_that_keeps_to_the_indexes() {
    SimRuntime::with_seed(85).block_on(async {
        let cluster = cluster(85).await;
        let queries = Queries::new(&cluster);
        let only = "CREATE CONSTRAINT names FOR (n:Person) REQUIRE n.name IS UNIQUE";
        let _made = ask(&cluster, only).await;
        let named = |of: &str| record([("name", text(of))]);
        let person = [name("Person")];
        let ann = add(&cluster, &person, &named("Ann"), &[]).await;
        let bob = add(&cluster, &person, &named("Bob"), &[ann]).await;

        let all = async |statements: &[Statement]| {
            let texts = statements.iter();
            let texts: Vec<_> = texts.map(Statement::query).collect();
            queries.all(HERE, &texts).await
        };
        let taken = [
            Statement::set(ann, &named("Cy")),
            Statement::add_node(&person, &named("Bob"), &[]),
        ];
        let refused = all(&taken).await.unwrap_err();
        assert!(refused.to_string().contains("only one"), "{refused}");
        let swapped = [
            Statement::set(ann, &named("Bob")),
            Statement::set(bob, &named("Ann")),
            Statement::nodes(&[ann]),
        ];
        let answers = all(&swapped).await.unwrap();
        let shown = answers[2].rows()[0][1].to_string();
        assert!(
            shown.contains("Bob"),
            "it is as those before left it: {shown}"
        );
        let ordered = "MATCH (n:Person) RETURN n.name AS name ORDER BY ELEMENT_ID(n) = $ann DESC";
        let given = BTreeMap::from([("ann".to_owned(), id(ann))]);
        let left = queries.gql(HERE, ordered, &given).await.unwrap();
        assert_eq!(left.rows(), [vec![text("Bob")], vec![text("Ann")]]);
    });
}

#[test]
fn a_change_in_sql_is_counted_for_who_asks() {
    SimRuntime::with_seed(90).block_on(async {
        let cluster = cluster(90).await;
        let queries = Queries::new(&cluster);
        let none = BTreeMap::new();
        let table = Text::sql("CREATE TABLE t (k INT)");
        let _made = queries.ask(HERE, table, &none).await.unwrap();
        let insert = "INSERT INTO t VALUES (1), (2)";
        for (text, count) in [(Text::sql(insert), 0), (Text::counted(insert), 2)] {
            let answer = queries.ask(HERE, text, &none).await.unwrap();
            assert_eq!(answer.count(), count);
        }
    });
}

//= docs/protection.md#memory-for-requests
//= type=test
//# One in SQL has at most 1,664 columns, and joins at most 256 tables.
//= docs/protection.md#memory-for-requests
//= type=test
//# One whose queries within each other make more work than its length allows
//# is refused with `54001` over PostgreSQL.
#[test]
fn a_short_text_is_no_long_work() {
    SimRuntime::with_seed(91).block_on(async {
        let cluster = cluster(1).await;
        let queries = Queries::new(&cluster);
        let none = BTreeMap::new();
        let nested = |form: &str, levels| {
            (0..levels).fold("1".to_owned(), |inner, _| form.replace("{}", &inner))
        };
        let listed = |count: usize, one: &dyn Fn(usize) -> String| {
            (0..count).map(one).collect::<Vec<_>>().join(", ")
        };
        let columns = |count| format!("SELECT {}", listed(count, &|n| format!("1 AS a{n}")));
        let tables = |count| {
            let tables = listed(count, &|n| format!("(SELECT 1 AS a) AS x{n}"));
            format!("SELECT count(*) FROM {tables}")
        };

        let twice = "(SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY {}))";
        for fine in [
            columns(1_664),
            tables(256),
            format!("SELECT {}", nested("substring({}::text from 1 for 2)", 20)),
        ] {
            let short: String = fine.chars().take(60).collect();
            let answer = queries.explain(HERE, &Text::sql(fine), &none).await;
            assert!(answer.is_ok(), "{short}: {:?}", answer.err());
        }
        for (text, state) in [
            (columns(1_665), "54011"),
            (tables(257), "54001"),
            (format!("SELECT {}", nested(twice, 14)), "54001"),
        ] {
            let answer = queries.explain(HERE, &Text::sql(text), &none).await;
            let refused = answer.map(drop).map_err(|why| State::from(&why));
            assert_eq!(refused.as_ref().map_err(State::code), Err(state));
        }
    });
}

//= docs/protection.md#memory-for-requests
//= type=test
//# One in GQL has at most 256 path patterns and `FOR` statements, at most 1,024 other
//# statements, edge patterns and `LET` bindings, and at most 1,664 columns in a result.
//= docs/protection.md#memory-for-requests
//= type=test
//# What one `INSERT` adds does not count.
//= docs/protection.md#memory-for-requests
//= type=test
//# `EXPLAIN` tells of a query of at most 2,048 steps.
#[test]
fn a_query_of_many_parts_is_refused_before_it_is_planned() {
    // Without optimization each of them takes many times the stack that it does with.
    let apart = thread::Builder::new().stack_size(1 << 26);
    let asking = apart.spawn(|| SimRuntime::with_seed(92).block_on(many_parts()));
    asking.unwrap().join().unwrap();
}

async fn many_parts() {
    let cluster = cluster(1).await;
    let queries = Queries::new(&cluster);
    let none = BTreeMap::new();
    let many = |one: &str, count: usize| {
        let parts = (0..count).map(|n| one.replace('#', &n.to_string()));
        parts.collect::<Vec<_>>().join(" ")
    };
    for (part, most) in [
        ("MATCH (a)", 256),
        ("FOR x# IN [1]", 256),
        ("FILTER TRUE", 1_023),
        ("LET x# = 1", 511),
    ] {
        let of = |count| Text::gql(format!("{} RETURN 1", many(part, count)));
        let answer = queries.explain(HERE, &of(most), &none).await;
        assert!(answer.is_ok(), "{part}: {:?}", answer.err());
        let refused = queries.explain(HERE, &of(most + 1), &none).await;
        let why = refused.map(drop).map_err(|why| why.to_string());
        let why = why.unwrap_err();
        assert!(why.contains("a query has at most"), "{part}: {why}");
    }
    for (columns, is_fine) in [(1_664, true), (1_665, false)] {
        let listed = vec!["1"; columns].join(", ");
        let wide = Text::gql(format!("RETURN {listed}"));
        let answer = queries.explain(HERE, &wide, &none).await;
        assert_eq!(answer.is_ok(), is_fine, "{columns} columns");
    }
    let added = Text::gql(format!("INSERT {}()", "(), ".repeat(3_000)));
    let told = queries.explain(HERE, &added, &none).await.map(drop);
    let why = told.map_err(|why| why.to_string()).unwrap_err();
    assert!(why.contains("at most 2048 steps"), "{why}");
    let added = queries.ask(HERE, added, &none).await;
    assert!(added.is_ok(), "{:?}", added.err());
}

#[test]
fn a_text_that_there_is_no_room_to_read_is_refused() {
    SimRuntime::with_seed(90).block_on(async {
        let cluster = cluster(1).await;
        let queries = Queries::new(&cluster).in_room(Room::for_most(1 << 18));
        let none = BTreeMap::new();
        let text = |count| Text::sql(format!("SELECT {}", vec!["19"; count].join(", ")));
        let short = queries.ask(HERE, text(3), &none).await.unwrap();
        assert_eq!(short.rows().len(), 1);

        let refused = |answer: Result<(), Unanswered>| {
            let state = answer.as_ref().map_err(State::from);
            assert_eq!(state, Err(State::OutOfMemory), "{answer:?}");
        };
        let long = text(1_000);
        refused(queries.ask(HERE, long.clone(), &none).await.map(drop));
        refused(queries.read(HERE, long.clone(), &none).await.map(drop));
        let now = (HERE, Snapshot::now(&cluster, HERE).moment());
        refused(queries.read_at(now, long.clone(), &none).await.map(drop));
        refused(queries.explain(HERE, &long, &none).await.map(drop));
        let several = [(text(3), &none), (long.clone(), &none)];
        refused(queries.all(HERE, &several).await.map(drop));
        let mut transaction = queries.begin(HERE);
        refused(transaction.explain(&long, &none).await.map(drop));
        refused(transaction.ask(long, &none).await.map(drop));
    });
}
