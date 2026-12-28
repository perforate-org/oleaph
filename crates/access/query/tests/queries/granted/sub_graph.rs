//! What a program asks of a part of a graph.

use std::collections::BTreeMap;

use oleaph_crypto::Principal;
use oleaph_gql::{Comparison, Hop, Statement, SubGraph, Test, Way};
use oleaph_graph::GlobalVertexId;
use oleaph_query::{Queries, Text, Unanswered, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use openraft_rt_sim::SimRuntime;

use crate::edits::ask;
use crate::graph::{HERE, cluster, name};

fn is(property: &str, value: &Value) -> Test {
    Test::new(name(property), Comparison::Equal, value).unwrap()
}

/// The people that are public, and what they know of each other for long.
fn public() -> SubGraph {
    let since = Test::new(name("since"), Comparison::Less, &Value::Int64(5));
    SubGraph::default()
        .of_nodes([(name("Person"), vec![is("public", &Value::Bool(true))])])
        .of_edges([(name("KNOWS"), vec![since.unwrap()])])
}

fn node(value: &Value) -> GlobalVertexId {
    let Value::Uint64(bits) = value else {
        panic!("{value:?}")
    };
    GlobalVertexId::from_bits(*bits).unwrap()
}

const fn id(node: GlobalVertexId) -> Value {
    Value::Uint64(node.to_bits())
}

/// Ann and Cid, who are public, Bob, who is not, and a post, each of whom knows
/// the next.
async fn people(cluster: &Cluster) -> [GlobalVertexId; 4] {
    let made = "INSERT (a:Person {name: 'Ann', public: TRUE})-[:KNOWS {since: 1}]->\
                (b:Person {name: 'Bob', public: FALSE})-[:KNOWS {since: 2}]->\
                (c:Person {name: 'Cid', public: TRUE})-[:KNOWS {since: 3}]->\
                (p:Post {public: TRUE}), \
                (a)-[:KNOWS {since: 4}]->(c), (a)-[:KNOWS {since: 9}]->(c), \
                (a)-[:LIKES]->(c) \
                RETURN ELEMENT_ID(a), ELEMENT_ID(b), ELEMENT_ID(c), ELEMENT_ID(p)";
    let rows = ask(cluster, made).await;
    [0, 1, 2, 3].map(|place| node(&rows[0][place]))
}

/// What `queries` answer to `statement`, asked of what is public.
async fn asked<S: oleaph_client::Shards>(
    queries: &Queries<'_, S>,
    statement: Statement,
) -> Result<Vec<Vec<Value>>, Unanswered> {
    let answer = queries.answer(HERE, &statement.within(public())).await;
    Ok(answer?.rows().to_vec())
}

fn along(labels: &[&str], way: Way) -> Hop {
    let labels = labels.iter().copied().map(name).collect();
    Hop { labels, way }
}

//= docs/queries.md#part-of-a-graph
//# Counts, paths and queries see nothing else.
#[test]
fn the_rest_of_a_graph_is_not_there() {
    SimRuntime::with_seed(91).block_on(async {
        let cluster = cluster(91).await;
        let [ann, bob, cid, post] = people(&cluster).await;
        let queries = Queries::new(&cluster);
        let rows = async |statement| asked(&queries, statement).await.unwrap();

        let mut nodes = rows(Statement::nodes(&[ann, bob, cid, post])).await;
        nodes.sort_by_key(|row| [ann, cid].map(id).iter().position(|id| *id == row[0]));
        let ids: Vec<_> = nodes.iter().map(|row| node(&row[0])).collect();
        assert_eq!(ids, [ann, cid]);

        for way in [Way::Out, Way::Either] {
            let every = rows(Statement::neighbors(&[ann], &along(&[], way))).await;
            assert_eq!(every, [[id(ann), id(cid)]], "one of three edges");
        }
        let degree = rows(Statement::degrees(&[cid], &along(&[], Way::Either))).await;
        assert_eq!(degree, [[id(cid), Value::Int64(1)]]);
        assert_eq!(
            rows(Statement::linked([ann, cid], &name("LIKES")))
                .await
                .len(),
            0
        );
        let twice = [along(&[], Way::Out), along(&[], Way::In)];
        assert_eq!(rows(Statement::follow(&[cid], &twice)).await.len(), 0);

        let all = along(&[], Way::Out);
        for (to, count) in [(cid, 1), (bob, 0), (post, 0)] {
            let path = rows(Statement::shortest([ann, to], &all)).await;
            assert_eq!(path.len(), count);
        }
        let only = "MATCH (n) RETURN COUNT(*)";
        let count = Statement::new(Text::gql(only), BTreeMap::new());
        assert_eq!(rows(count).await, [[Value::Int64(2)]]);
    });
}

//= docs/queries.md#part-of-a-graph
//# A change fails if it would leave what it writes outside of the part
#[test]
fn only_what_is_in_a_part_is_changed() {
    SimRuntime::with_seed(92).block_on(async {
        let cluster = cluster(92).await;
        let [ann, bob, cid, _] = people(&cluster).await;
        let _none = ask(
            &cluster,
            "CREATE CONSTRAINT one FOR (p:Person) REQUIRE p.name IS UNIQUE",
        )
        .await;
        let queries = Queries::new(&cluster);
        let done = async |statement| asked(&queries, statement).await;
        let of = |property: &str, value| BTreeMap::from([(name(property), value)]);
        let named = |text: &str| of("name", Value::Text(text.to_owned()));

        let knows = name("KNOWS");
        for of_bob in [
            Statement::set(bob, &named("Rob")),
            Statement::add_edge([ann, bob], &knows, &BTreeMap::new()),
        ] {
            let missed = done(of_bob).await;
            assert!(matches!(missed, Err(Unanswered::Missing(_))), "{missed:?}");
        }

        let _one = done(Statement::set(ann, &named("Anne"))).await.unwrap();
        let taken = done(Statement::set(ann, &named("Bob"))).await.unwrap_err();
        let taken = taken.to_string();
        assert!(
            taken.contains("another has this value"),
            "it is told why: {taken}"
        );

        // What is to be in it has to be.
        for out in [
            Statement::set(ann, &of("public", Value::Bool(false))),
            Statement::remove_labels(ann, &[name("Person")]),
            Statement::add_labels(ann, &[name("Admin")]),
            Statement::add_node(&[name("Person")], &named("Dan"), &[]),
            Statement::add_edge([ann, cid], &name("LIKES"), &BTreeMap::new()),
            Statement::add_edge([ann, cid], &knows, &BTreeMap::new()),
            Statement::add_edge([ann, cid], &knows, &of("since", Value::Int64(7))),
        ] {
            let refused = done(out.clone()).await;
            let refused = refused.map_err(|unanswered| unanswered.to_string());
            let is_told = matches!(&refused, Err(why) if why.contains("outside of the part"));
            assert!(is_told, "{out:?} {refused:?}");
        }
        let mut dan = named("Dan");
        dan.extend(of("public", Value::Bool(true)));
        let dan = done(Statement::add_node(&[name("Person")], &dan, &[]));
        let dan = node(&dan.await.unwrap()[0][0]);
        let edge = Statement::add_edge([dan, ann], &knows, &of("since", Value::Int64(0)));
        assert_eq!(done(edge).await.unwrap(), [[Value::Int64(1)]]);

        // An edge that is not in it stays, unless its node goes.
        let count = async |statement| match &done(statement).await.unwrap()[..] {
            [row] => row.clone(),
            rows => panic!("{rows:?}"),
        };
        let left = "MATCH (:Person {name: 'Anne'})-[e]->() RETURN COUNT(*)";
        for (statement, changed, edges) in [
            (Statement::remove_edges([ann, cid], &knows), 1, 3),
            (Statement::remove_node(cid), 1, 1),
            (Statement::remove_node(bob), 0, 1),
            (Statement::merge_nodes([ann, dan]), 1, 1),
            (Statement::merge_nodes([ann, bob]), 0, 1),
        ] {
            assert_eq!(count(statement.clone()).await, [Value::Int64(changed)]);
            let there = ask(&cluster, left).await;
            assert_eq!(there, [[Value::Int64(edges)]], "{statement:?}");
        }
    });
}

//= docs/queries.md#part-of-a-graph
//# `subGraph` of a part gives what both of them choose.
#[test]
fn a_part_of_a_part_is_in_both() {
    SimRuntime::with_seed(93).block_on(async {
        let cluster = cluster(93).await;
        let [ann, bob, cid, post] = people(&cluster).await;
        let queries = Queries::new(&cluster);
        let of = |label, value: &str| {
            let named = is("name", &Value::Text(value.to_owned()));
            SubGraph::default().of_nodes([(name(label), vec![named])])
        };
        let all = Statement::nodes(&[ann, bob, cid, post]);
        for (part, count) in [
            (SubGraph::default(), 2),
            (of("Person", "Ann"), 1),
            (of("Person", "Bob"), 0),
            (
                SubGraph::default().of_nodes([(name("Post"), Vec::new())]),
                0,
            ),
        ] {
            for both in [[public(), part.clone()], [part.clone(), public()]] {
                let [first, second] = both;
                let statement = all.clone().within(first).within(second);
                let answer = queries.answer(HERE, &statement).await.unwrap();
                assert_eq!(answer.rows().len(), count, "{part:?}");
            }
        }
    });
}

//= docs/queries.md#part-of-a-graph
//# Someone with permissions finds in a part only what they may see.
#[test]
fn nobody_does_in_a_part_what_they_may_not() {
    SimRuntime::with_seed(94).block_on(async {
        let cluster = cluster(94).await;
        let [ann, bob, cid, post] = people(&cluster).await;
        let someone = Principal::self_authenticating(b"someone");
        let trusted = Queries::new(&cluster);
        let theirs = trusted.by(Some(someone));
        let all = || Statement::nodes(&[ann, bob, cid, post]);
        assert_eq!(asked(&theirs, all()).await.unwrap().len(), 2);
        let ids =
            |rows: Vec<Vec<Value>>| -> Vec<_> { rows.iter().map(|row| node(&row[0])).collect() };

        let mine = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Person FOR (p:Person) \
                    WHERE p.name <> 'Ann' TO PUBLIC";
        let edges = "GRANT MATCH ON GRAPH CURRENT_GRAPH EDGES * TO PUBLIC";
        for grant in [mine, edges] {
            let _none = ask(&cluster, grant).await;
        }
        assert_eq!(ids(asked(&theirs, all()).await.unwrap()), [cid]);
        assert_eq!(ids(asked(&trusted, all()).await.unwrap()).len(), 2);
        let named = BTreeMap::from([(name("name"), Value::Null)]);
        let changed = asked(&theirs, Statement::set(cid, &named)).await;
        assert!(changed.is_err(), "{changed:?}");
        let define = Statement::new(Text::gql("CREATE INDEX ON Person (age)"), BTreeMap::new());
        let defined = asked(&trusted, define).await;
        assert!(defined.is_err(), "{defined:?}");
    });
}

/// A node goes by the names that it knows of, and hears of newer ones first
/// where a part is of those.
#[test]
fn a_part_of_what_came_since_is_changed() {
    SimRuntime::with_seed(95).block_on(async {
        let cluster = cluster(95).await;
        let [ann, ..] = people(&cluster).await;
        let queries = Queries::new(&cluster);
        let _known = asked(&queries, Statement::nodes(&[ann])).await.unwrap();
        let fan = ask(&cluster, "INSERT (f:Fan) RETURN ELEMENT_ID(f)").await;
        let fans = SubGraph::default().of_nodes([(name("Fan"), Vec::new())]);
        let gone = Statement::remove_node(node(&fan[0][0])).within(fans);
        let gone = queries.answer(HERE, &gone).await.unwrap();
        assert_eq!(gone.rows(), [[Value::Int64(1)]]);
    });
}
