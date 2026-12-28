//! What an answer shows of the graph comes with the rows that hold it.

use std::collections::BTreeMap;

use oleaph_gql::{Named, Value};

use crate::graph::{Held, Link, Node, name};

/// Every second one of `nodes` is on the same shard. Each leads by `links`
/// edges without properties to the next there.
fn chain(nodes: usize, long: &str) -> Held {
    let names = [
        Named::NodeLabel(name("N")),
        Named::EdgeLabel(name("R")),
        Named::EdgeLabel(name("S")),
        Named::Property(name("x")),
        Named::Property(name("note")),
    ];
    let node = |x| Node {
        labels: vec!["N"],
        properties: BTreeMap::from([
            ("x", Value::Int64(x)),
            ("note", Value::Text(long.to_owned())),
        ]),
    };
    let links: Vec<_> = (2..nodes)
        .map(|to| Link {
            from: to - 2,
            label: "R",
            to,
        })
        .collect();
    let nodes: Vec<_> = (0_i64..).map(node).take(nodes).collect();
    let mut held = Held::new(&names, &nodes, &links);
    let text = "MATCH (a:N {x: 0}), (b:N {x: 2}) INSERT (a)-[:S {x: 7}]->(b)";
    let _made = held.edit(text, &BTreeMap::new()).unwrap();
    held.patient()
}

/// Checks that `text` finds in `held` what it does without shards, and says
/// how often rows went to one and how much was read besides.
fn counts(held: &Held, text: &str) -> [usize; 2] {
    let first = BTreeMap::from([("id".to_owned(), Value::Uint64(held.nodes()[0].to_bits()))]);
    let wanted = held.gql(text, &first).unwrap();
    assert!(!wanted.rows().is_empty(), "{text}");
    let counted = || [held.trips(), held.fetched()];
    let before = counted();
    assert_eq!(held.spread(text, &first).unwrap(), wanted, "{text}");
    let after = counted();
    [after[0] - before[0], after[1] - before[1]]
}

#[test]
fn what_an_answer_shows_takes_no_trip_of_its_own() {
    let held = chain(8, "");
    for (rest, trips) in [
        ("RETURN a", [1, 0]),
        ("RETURN a, b.x AS x, e, c", [1, 0]),
        ("RETURN DISTINCT b", [1, 0]),
        ("RETURN b ORDER BY b.x DESC LIMIT 1", [1, 0]),
        ("RETURN {of: [b], by: e} AS pair ORDER BY b.x", [1, 0]),
        ("RETURN collect_list(c) AS all, b", [1, 0]),
        ("RETURN collect_list({c: c, e: e}) AS all", [1, 0]),
        ("RETURN count(c) AS all, max(c.x) AS x", [1, 0]),
        ("RETURN COALESCE(NULL, b) AS b LIMIT 1", [1, 0]),
        (
            "RETURN CASE WHEN c.x > 100 THEN a ELSE c END AS one ORDER BY c.x",
            [1, 0],
        ),
        ("LET d = b RETURN d ORDER BY d.x", [1, 0]),
        ("RETURN DISTINCT b AS n NEXT FOR m IN [n] RETURN m", [1, 0]),
        ("RETURN LET d = c IN d END AS d LIMIT 1", [1, 0]),
        ("OPTIONAL MATCH (c)-[:S]->(d) RETURN b, d", [1, 0]),
    ] {
        let text = format!("MATCH (a)-[e:S]->(b)-[:R]->(c) WHERE ELEMENT_ID(a) = $id {rest}");
        assert_eq!(counts(&held, &text), trips, "{text}");
    }
}

/// What the graph has is read for all rows into places beside theirs, of which
/// none is that of a name within an expression.
#[test]
fn a_name_within_an_expression_keeps_out_of_what_is_read_beside_it() {
    let held = chain(4, "far");
    let text = "MATCH (a:N) RETURN LET y = 7 IN a.note END AS note, a.x AS x ORDER BY x";
    let found = held.gql(text, &BTreeMap::new()).unwrap();
    let wanted = (0..4).map(|x| [Value::Text("far".to_owned()), Value::Int64(x)]);
    assert_eq!(found.rows(), wanted.collect::<Vec<_>>());
}

#[test]
fn what_a_walk_or_another_query_brings_is_shown_likewise() {
    let held = chain(8, "");
    for (text, trips) in [
        (
            "MATCH p = (a)-[:R]->{1,3}(b) WHERE ELEMENT_ID(a) = $id RETURN p",
            [1, 0],
        ),
        (
            "MATCH (a) WHERE ELEMENT_ID(a) = $id RETURN a AS n \
             UNION MATCH (a)-[:R]->(b) WHERE ELEMENT_ID(a) = $id RETURN b AS n",
            [2, 0],
        ),
    ] {
        assert_eq!(counts(&held, text), trips, "{text}");
    }
}

/// Another shard has what they lead to, which only a trip there tells.
#[test]
fn what_lies_elsewhere_is_read_there() {
    let mut held = chain(3, "");
    let link = "MATCH (a:N {x: 0}), (b:N {x: 1}) INSERT (a)-[:S]->(b)";
    let _made = held.edit(link, &BTreeMap::new()).unwrap();
    let found = "MATCH (a)-[:S]->(b) WHERE ELEMENT_ID(a) = $id RETURN a, b";
    assert_eq!(counts(&held, found), [1, 2], "the labels and the record");
    let sorted = format!("{found} ORDER BY b.x");
    assert_eq!(counts(&held, &sorted), [2, 0]);
}

#[test]
fn no_more_than_fits_is_told_with_the_rows() {
    let held = chain(6, &"long".repeat(200_000));
    let text = "MATCH (a)-[:R]->(b)-[:R]->(c) WHERE ELEMENT_ID(a) = $id RETURN a, b, c";
    assert_eq!(
        counts(&held, text),
        [1, 2],
        "of the last, too many bytes on"
    );
}
