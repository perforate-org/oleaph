//! Edges that an index tells of beside their vertices.

use std::collections::BTreeMap;

use oleaph_gql::{Answer, End, Mark, Named, Value};
use proptest::collection::vec;
use proptest::prelude::*;

use crate::graph::{Failed, Held, Node, name};

/// A way to ask a graph a query.
type Ask = fn(&Held, &str, &BTreeMap<String, Value>) -> Result<Answer, Failed>;

const ASKS: [Ask; 2] = [Held::gql, Held::spread];

/// What an edge keeps.
#[derive(Debug, Clone, Copy)]
enum Kept {
    Nothing,
    /// A property that no index is of.
    Another,
    /// Nothing any more.
    Once,
    At(i64),
    /// This and a half.
    AtHalf(i64),
}

/// The edges of these from one node to another, by their numbers.
fn graph(nodes: usize, edges: &[(usize, usize, Kept)]) -> Held {
    let names = [
        Named::NodeLabel(name("P")),
        Named::EdgeLabel(name("R")),
        Named::Property(name("n")),
        Named::Property(name("at")),
        Named::Property(name("x")),
    ];
    let nodes: Vec<_> = (0_i64..)
        .take(nodes)
        .map(|number| Node {
            labels: vec!["P"],
            properties: BTreeMap::from([("n", Value::Int64(number))]),
        })
        .collect();
    let mut held = Held::new(&names, &nodes, &[]);
    for (from, to, kept) in edges {
        let keeps = match kept {
            Kept::Nothing => String::new(),
            Kept::Another => "{x: 1}".to_owned(),
            Kept::Once => "{at: 1}".to_owned(),
            Kept::At(at) => format!("{{at: {at}, x: 2}}"),
            Kept::AtHalf(at) => format!("{{at: {at}.5e0}}"),
        };
        let ends = format!("MATCH (a:P {{n: {from}}}), (b:P {{n: {to}}})");
        let _made = held
            .edit(
                &format!("{ends} INSERT (a)-[:R {keeps}]->(b)"),
                &BTreeMap::new(),
            )
            .unwrap();
    }
    held
}

/// `held`, with an index of the edges at either end, which are kept by the
/// edits that take the properties away from those that had one [`Kept::Once`].
fn indexed(held: Held, edges: &[(usize, usize, Kept)]) -> Held {
    let held = held.indexed_at(End::From, ["R", "at"]);
    let mut held = held.indexed_at(End::To, ["R", "at"]).ready();
    unset(&mut held, edges);
    assert!(held.is_indexed_right(), "after {edges:?}");
    held
}

fn unset(held: &mut Held, edges: &[(usize, usize, Kept)]) {
    for (from, to, kept) in edges {
        if matches!(kept, Kept::Once) {
            let text = format!(
                "MATCH (a:P {{n: {from}}})-[e:R]->(b:P {{n: {to}}}) \
                 WHERE e.at = 1 AND e.x IS NULL REMOVE e.at"
            );
            let _changed = held.edit(&text, &BTreeMap::new()).unwrap();
        }
    }
}

fn node(held: &Held, at: usize) -> BTreeMap<String, Value> {
    let id = held.nodes()[at].to_bits();
    [("id".to_owned(), Value::Uint64(id))].into()
}

/// Node 0 with an edge to each other, the later the higher its number, of
/// `many`; and one without a value.
fn star(many: i64) -> Held {
    let last = usize::try_from(many).unwrap() + 1;
    let at = (1..=many).zip(1_usize..);
    let edges: Vec<_> = at
        .map(|(at, to)| (0, to, Kept::At(at)))
        .chain([(0, last, Kept::Nothing)])
        .collect();
    indexed(graph(last + 1, &edges), &edges)
}

/// Queries of [`star`] from the node of `$id`, the numbers they find, and how
/// many pages of an index and how often edges of a node are looked at.
const ANSWERS: &[(&str, &[i64], [usize; 2])] = &[
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id AND e.at = 7 RETURN b.n",
        &[7],
        [1, 0],
    ),
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id AND e.at > 38 RETURN b.n ORDER BY b.n",
        &[39, 40],
        [1, 0],
    ),
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id AND e.at = NULL RETURN b.n",
        &[],
        [0, 0],
    ),
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id RETURN b.n ORDER BY e.at LIMIT 3",
        &[1, 2, 3],
        [1, 0],
    ),
    // It has all of the others first.
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id \
         RETURN b.n ORDER BY e.at DESC NULLS LAST LIMIT 2",
        &[40, 39],
        [1, 0],
    ),
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id \
         RETURN b.n ORDER BY e.at DESC NULLS LAST OFFSET 1 LIMIT 2",
        &[39, 38],
        [1, 0],
    ),
    // Those without a value are read of the node itself.
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id \
         RETURN b.n ORDER BY e.at DESC NULLS FIRST LIMIT 2",
        &[41, 40],
        [2, 1],
    ),
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id AND e.at <= 9 \
         RETURN b.n ORDER BY e.at DESC LIMIT 2",
        &[9, 8],
        [1, 0],
    ),
    // Pages of 2, 4 and 8.
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id AND b.n < 32 \
         RETURN b.n ORDER BY e.at DESC NULLS LAST LIMIT 2",
        &[31, 30],
        [3, 0],
    ),
    // One without a value comes once, before all pages or after them.
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id AND (b.n < 36 OR b.n = 41) \
         RETURN b.n ORDER BY e.at DESC NULLS FIRST LIMIT 3",
        &[41, 35, 34],
        [3, 1],
    ),
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id AND (b.n < 2 OR b.n = 41) \
         RETURN b.n ORDER BY e.at DESC NULLS LAST LIMIT 2",
        &[1, 41],
        [6, 1],
    ),
    // By a name that it has in between.
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id LET t = e.at \
         RETURN b.n ORDER BY t LIMIT 2",
        &[1, 2],
        [1, 0],
    ),
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id \
         RETURN b.n, e.at AS t ORDER BY t LIMIT 2",
        &[1, 2],
        [1, 0],
    ),
    // How many rows come of a page is not to be told, so all are read.
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id \
         RETURN DISTINCT b.n, e.at ORDER BY e.at LIMIT 2",
        &[1, 2],
        [0, 3],
    ),
    // All before it, in both orders.
    (
        "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id RETURN b.n ORDER BY b.n LIMIT 1",
        &[1],
        [0, 3],
    ),
];

//= docs/queries.md#indexes
//# reads only as many edges as the answer needs
#[test]
fn a_few_edges_of_a_node_are_read_and_no_others() {
    let held = star(40);
    for ask in ASKS {
        for (text, wanted, looks) in ANSWERS {
            let counted = || [held.looks(), held.sides()];
            let before = counted();
            let answer = ask(&held, text, &node(&held, 0)).unwrap();
            let after = counted();
            let numbers = answer.rows().iter().map(|row| row[0].as_i128().unwrap());
            let wanted: Vec<_> = wanted.iter().copied().map(i128::from).collect();
            assert_eq!(numbers.collect::<Vec<_>>(), wanted, "{text}");
            let looked = [after[0] - before[0], after[1] - before[1]];
            assert_eq!(looked, *looks, "{text}");
        }
    }
}

/// Queries of [`star`] with one within or beside, and the numbers they find.
const WITHIN: [(&str, &[i128]); 3] = [
    (
        "CALL (a) { MATCH (a)-[e:R]->(b) RETURN b.n AS n ORDER BY e.at LIMIT 2 } RETURN n",
        &[1, 2],
    ),
    (
        "CALL (a) { MATCH (a)-[e:R]->(b) RETURN b.n AS n, e.at AS at \
         ORDER BY at DESC NULLS LAST LIMIT 2 } RETURN n, at",
        &[40, 39],
    ),
    (
        "MATCH (a)-[e:R]->(b) RETURN b.n AS n ORDER BY e.at LIMIT 1 \
         UNION ALL MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id \
         RETURN b.n AS n ORDER BY e.at LIMIT 2",
        &[1, 1, 2],
    ),
];

#[test]
fn a_query_within_reads_a_few_edges_of_a_node_and_no_others() {
    for (text, wanted) in WITHIN {
        let text = format!("MATCH (a) WHERE ELEMENT_ID(a) = $id {text}");
        assert_eq!(numbers(&star(40), &text), wanted, "{text}");
        for ask in ASKS {
            // As many of a node that has more.
            let looks = [40, 160].map(|many| {
                let held = star(many);
                let before = held.looks();
                let _answer = ask(&held, &text, &node(&held, 0)).unwrap();
                assert_eq!(held.sides(), 0, "{text}");
                held.looks() - before
            });
            assert_eq!(looks[0], looks[1], "{text}");
        }
    }
}

#[test]
fn the_first_few_of_a_node_take_a_trip_to_it_and_one_to_what_they_lead_to() {
    for (text, trips) in [
        // What they lead to is read of the few that are left, or else in the
        // two shards at once.
        (
            "RETURN b.n, e.at ORDER BY e.at DESC NULLS LAST LIMIT 3",
            [1, 3],
        ),
        // No more of those that a condition keeps.
        (
            "AND e.at < 39 RETURN b.n ORDER BY e.at DESC LIMIT 3",
            [1, 3],
        ),
        (
            "AND b.n < 90 RETURN e.at ORDER BY e.at DESC NULLS LAST LIMIT 3",
            [3, 0],
        ),
    ] {
        let held = star(40);
        let before = held.fetched();
        let text = format!("MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id {text}");
        let answer = held.spread(&text, &node(&held, 0)).unwrap();
        assert_eq!(answer.rows().len(), 3);
        assert_eq!([held.trips(), held.fetched() - before], trips, "{text}");
    }
}

/// The numbers in the first column of what `text` finds from node 0 of `held`,
/// however it is asked.
fn numbers(held: &Held, text: &str) -> Vec<i128> {
    let [here, spread] = ASKS.map(|ask| {
        let answer = ask(held, text, &node(held, 0)).unwrap();
        let numbers = answer.rows().iter().map(|row| row[0].as_i128().unwrap());
        numbers.collect::<Vec<_>>()
    });
    assert_eq!(here, spread, "{text}");
    here
}

#[test]
fn edges_with_one_value_are_put_in_the_rest_of_the_order() {
    let edges: Vec<_> = (1..=9).map(|to| (0, to, Kept::At(1))).collect();
    let held = indexed(graph(10, &edges), &edges);
    let text = "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id RETURN b.n ORDER BY";
    for order in ["e.at", "e.at DESC"] {
        let first = numbers(&held, &format!("{text} {order}, b.n LIMIT 2"));
        assert_eq!(first, [1, 2], "{order}");
        let last = numbers(&held, &format!("{text} {order}, b.n DESC LIMIT 2"));
        assert_eq!(last, [9, 8], "{order}");
    }
}

#[test]
fn those_that_a_few_were_taken_of_before_are_no_others() {
    let text = "MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id \
                ORDER BY b.n DESC LIMIT 3 RETURN b.n ORDER BY e.at LIMIT 1";
    assert_eq!(numbers(&star(40), text), [39]);
}

#[test]
fn an_edge_without_a_value_waits_for_those_of_other_nodes() {
    let edges = [
        (0, 1, Kept::Nothing),
        (0, 2, Kept::Nothing),
        (1, 3, Kept::Nothing),
        (1, 4, Kept::Nothing),
        (2, 5, Kept::At(5)),
        (2, 6, Kept::At(6)),
        (2, 7, Kept::At(7)),
        (2, 8, Kept::At(8)),
    ];
    let held = indexed(graph(9, &edges), &edges);
    let text = "MATCH (x)-[:R]->(a)-[e:R]->(b) WHERE ELEMENT_ID(x) = $id \
                AND b.n <> 5 AND b.n <> 6 RETURN b.n ORDER BY e.at LIMIT 2";
    assert_eq!(numbers(&held, text), [7, 8]);
}

#[test]
fn an_index_that_is_not_whole_is_not_gone_by() {
    let held = star(9).marked(Mark::default());
    for text in [
        "AND e.at = 7 RETURN b.n",
        "RETURN b.n ORDER BY e.at LIMIT 2",
    ] {
        for ask in ASKS {
            let before = held.sides();
            let text = format!("MATCH (a)-[e:R]->(b) WHERE ELEMENT_ID(a) = $id {text}");
            let _answer = ask(&held, &text, &node(&held, 0)).unwrap();
            assert_ne!(held.sides(), before, "{text}");
        }
    }
}

#[test]
fn an_edge_that_was_just_added_is_of_its_own_node() {
    let mut held = star(3);
    let text = "MATCH (a:P {n: 0}), (b:P {n: 1}) INSERT (b)-[:R {at: 7}]->(b) \
                MATCH (a)-[e:R]->(c) WHERE e.at = 7 SET c.n = 70";
    let _changed = held.edit(text, &BTreeMap::new()).unwrap();
    assert!(numbers(&held, "MATCH (c:P {n: 70}) RETURN c.n").is_empty());
}

#[test]
fn what_has_no_name_is_another_in_each_pattern() {
    let mut held = star(3);
    for text in [
        "MATCH (a)-[:R]->() MATCH (b)-[:R]->() RETURN count(*)",
        "MATCH ()-[:R]->() MATCH ()-[:R]->() RETURN count(*)",
    ] {
        assert_eq!(numbers(&held, text), [16], "{text}");
    }
    let twice = "INSERT (:P {n: 50})-[:R]->(:P {n: 51}) INSERT (:P {n: 52})-[:R]->(:P {n: 53})";
    let _made = held.edit(twice, &BTreeMap::new()).unwrap();
    let made = "MATCH (a:P)-[:R]->(b:P) WHERE a.n >= 50 RETURN a.n + b.n ORDER BY a.n";
    assert_eq!(numbers(&held, made), [101, 105]);
    let merges = "MATCH (a:P {n: 0}) \
                MERGE (a)-[:R {x: 1}]->(a) MERGE (a)-[:R {x: 2}]->(a) \
                MERGE (a)-[:R]->(a) RETURN a.n";
    let (answer, _) = held.edit(merges, &BTreeMap::new()).unwrap();
    assert_eq!(answer.rows().len(), 2, "either edge is one of the last");
    let loops = "MATCH (a)-[:R]->(a) WHERE ELEMENT_ID(a) = $id RETURN count(*)";
    assert_eq!(numbers(&held, loops), [2]);
}

/// What rows are put in order by, and those that conditions keep.
const ORDERS: [&str; 6] = [
    "e.at, b.n, a.n",
    "e.at DESC, b.n, a.n",
    "e.at NULLS FIRST, b.n, a.n",
    "e.at DESC NULLS LAST, b.n, a.n",
    "at DESC, b.n, a.n",
    "b.n, e.at, a.n",
];
const CONDITIONS: [&str; 10] = [
    "e.at IS NULL",
    "TRUE",
    "e.at >= 1",
    "e.at < 2 AND b.n <> 1",
    "e.at = 1",
    "e.at IN (0, 2, 3)",
    "e.at = 2 OR e.at < 1",
    "e.at IN (1, 2) AND e.at IN (0, 2)",
    "e.x IS NULL",
    "b.n > 2",
];
const PATTERNS: [&str; 5] = [
    "(a)-[e:R]->(b)",
    "(b)<-[e:R]-(a)",
    "(b)-[e:R]->(a)",
    "(a)-[e:R]-(b)",
    "(a)-[:R]->(c)-[e:R]->(b)",
];

fn edges() -> impl Strategy<Value = Vec<(usize, usize, Kept)>> {
    let kept = prop_oneof![
        Just(Kept::Nothing),
        Just(Kept::Another),
        Just(Kept::Once),
        (0_i64..4).prop_map(Kept::At),
        (0_i64..4).prop_map(Kept::At),
        (0_i64..4).prop_map(Kept::AtHalf),
    ];
    vec((0_usize..2, 0_usize..6, kept), 0..12)
}

proptest! {
    #![proptest_config(ProptestConfig { max_shrink_time: 10_000, ..ProptestConfig::default() })]
    #[test]
    fn an_index_beside_the_nodes_changes_no_answer(
        edges in edges(),
        order in prop::sample::select(ORDERS.to_vec()),
        condition in prop::sample::select(CONDITIONS.to_vec()),
        pattern in prop::sample::select(PATTERNS.to_vec()),
        (first, most) in (0_usize..3, 1_usize..5),
        is_known in any::<bool>(),
    ) {
        let mut plain = graph(6, &edges);
        unset(&mut plain, &edges);
        let held = indexed(graph(6, &edges), &edges);
        let of = if is_known { "ELEMENT_ID(a) = $id AND " } else { "" };
        let text = format!(
            "MATCH {pattern} WHERE {of}{condition} \
             RETURN a.n, b.n, e.at AS at, e.x ORDER BY {order} OFFSET {first} LIMIT {most}"
        );
        // Those alike in all that the order goes by may come in any.
        let told = |answer: &Answer| -> Vec<_> {
            answer.rows().iter().map(|row| format!("{:?}", &row[..3])).collect()
        };
        let wanted = told(&plain.gql(&text, &node(&plain, 0)).unwrap());
        for ask in ASKS {
            let answer = ask(&held, &text, &node(&held, 0)).unwrap();
            prop_assert_eq!(&told(&answer), &wanted, "{}", &text);
        }
        let held = held.marked(Mark::default());
        for ask in ASKS {
            let answer = ask(&held, &text, &node(&held, 0)).unwrap();
            prop_assert_eq!(&told(&answer), &wanted, "unmarked: {}", &text);
        }
    }
}
