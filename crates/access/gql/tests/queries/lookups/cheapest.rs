//! Paths whose edges cost the least.

use std::collections::BTreeMap;

use oleaph_gql::Value;

use crate::graph::Held;
use crate::graph::asked::{Asked, listed};

/// Towns, and roads between them: by way of B, D is nearer to A than straight on.
const ROADS: [&str; 2] = [
    "INSERT (:Town {name: 'A', high: 1}), (:Town {name: 'B', high: 9}), \
     (:Town {name: 'C', high: 2}), (:Town {name: 'D', high: 3}), (:Town {name: 'E', high: 4})",
    "MATCH (a {name: 'A'}), (b {name: 'B'}), (c {name: 'C'}), (d {name: 'D'}), (e {name: 'E'}) \
     INSERT (a)-[:ROAD {km: 1, no: 1}]->(b), (a)-[:ROAD {km: 0.5, no: 2, shut: true}]->(b), \
     (b)-[:ROAD {km: 1.5, no: 3}]->(d), (a)-[:ROAD {km: 4, no: 4}]->(d), \
     (a)-[:ROAD {km: 0.5, no: 5}]->(c), (c)-[:ROAD {no: 6}]->(d), \
     (d)-[:ROAD {km: 2, no: 7}]->(a), (d)-[:ROAD {km: 3, no: 8}]->(e), \
     (e)-[:RAIL {km: 0, no: 9}]->(a)",
];

fn roads() -> Asked {
    let mut roads = Asked::default();
    for text in ROADS {
        roads.writes(text);
    }
    roads
}

/// The rows that `text` comes to on one shard, which are those on two, in order.
fn rows(held: &Held, text: &str) -> Vec<Vec<Value>> {
    let given = BTreeMap::from([("more".to_owned(), Value::Int64(3))]);
    let answers = [held.gql(text, &given), held.spread(text, &given)];
    let [one, apart] = answers.map(|answer| {
        let answer = answer.unwrap_or_else(|error| panic!("{text}: {error}"));
        let mut rows = answer.rows().to_vec();
        rows.sort_by_key(|row| format!("{row:?}"));
        rows
    });
    assert_eq!(one, apart, "{text}");
    one
}

/// Paths from A, and the numbers of their roads or what else they come to.
const PATHS: &[(&str, &str)] = &[
    // The cheapest is not the shortest, and no road is taken whose cost is not known.
    (
        "ANY CHEAPEST (a)-[e:ROAD WHERE e.shut IS NULL COST e.km]->*(d {name: 'D'}) \
         RETURN COLLECT_LIST(e.no) AS roads",
        "{1,3}",
    ),
    (
        "ANY CHEAPEST (a)-[e:ROAD COST e.km]->*(d {name: 'D'}) RETURN COLLECT_LIST(e.no) AS roads",
        "{2,3}",
    ),
    // One edge is the cheapest of those that meet what is asked.
    (
        "ANY CHEAPEST (a)-[e:ROAD COST e.km]->(b {name: 'B'}) RETURN e.no",
        "2",
    ),
    (
        "ANY CHEAPEST (a)-[e:ROAD WHERE e.shut IS NULL COST e.km]->(b {name: 'B'}) RETURN e.no",
        "1",
    ),
    (
        "ANY CHEAPEST (a)-[e:ROAD COST e.km]->(b {name: 'B'}) WHERE e.no = 1 RETURN e.no",
        "",
    ),
    // What is beside an edge may be asked for, but not where a path is chosen before.
    (
        "ANY CHEAPEST (a)((u)-[e:ROAD COST e.km]->(v) WHERE v.high < 5)+(d {name: 'D'}) \
         RETURN COLLECT_LIST(e.no) AS roads",
        "{4}",
    ),
    // A cost is any number that the edge alone gives.
    (
        "ANY CHEAPEST (a)-[:ROAD COST 1]->+(d {name: 'D'}) RETURN d.name",
        "D",
    ),
    (
        "ANY CHEAPEST (a)-[e:ROAD COST e.km + $more]->+(d {name: 'D'}) \
         RETURN COLLECT_LIST(e.no) AS roads",
        "{4}",
    ),
    (
        "ANY CHEAPEST (a)-[e:ROAD COST COALESCE(e.km, 0.25)]->+(d {name: 'D'}) \
         RETURN COLLECT_LIST(e.no) AS roads",
        "{5,6}",
    ),
    // All that cost as little, of whatever length.
    (
        "ALL CHEAPEST (a)-[e:ROAD WHERE e.km > 0.5 COST CASE WHEN e.no = 4 THEN 2.5 ELSE e.km END]\
         ->+(d {name: 'D'}) RETURN COUNT(e.no) AS roads",
        "1 ; 2",
    ),
    // At most, and at least, so many.
    (
        "ANY CHEAPEST (a)-[e:ROAD COST e.km]->{1,1}(d {name: 'D'}) RETURN SUM(e.no) AS roads",
        "4",
    ),
    (
        "ANY CHEAPEST (a)-[e:ROAD COST e.km]->{3,}(d {name: 'D'}) RETURN SUM(e.no) AS roads",
        "17",
    ),
    (
        "ANY CHEAPEST TRAIL (a)-[e:ROAD COST e.km]->{3,}(d {name: 'D'}) RETURN SUM(e.no) AS roads",
        "16",
    ),
    // So many of them, and all of the lowest costs.
    (
        "p = CHEAPEST 3 (a)-[e:ROAD COST e.km]->+(d {name: 'D'}) RETURN SUM(e.no) AS roads",
        "4 ; 4 ; 5",
    ),
    (
        "CHEAPEST 2 ACYCLIC PATHS (a)-[e:ROAD COST e.km]-+(z {name: 'E'}) RETURN SUM(e.no) AS roads",
        "13 ; 15",
    ),
    (
        "CHEAPEST 2 GROUPS (a)-[e:ROAD COST e.km]->+(d {name: 'D'}) RETURN SUM(e.no) AS roads",
        "4 ; 5",
    ),
    // Back to where it began, and to everywhere.
    (
        "ANY CHEAPEST (a)-[e:ROAD COST e.km]->+(a) RETURN COLLECT_LIST(e.no) AS roads",
        "{2,3,7}",
    ),
    (
        "ANY CHEAPEST TRAIL (a)-[e:ROAD COST e.km]-+(a) RETURN SUM(e.no) AS roads",
        "3",
    ),
    (
        "ANY CHEAPEST ACYCLIC (a)-[e:ROAD COST e.km]-+(a) RETURN SUM(e.no) AS roads",
        "",
    ),
    (
        "ANY CHEAPEST (a)-[e:ROAD COST e.km]->*(b) RETURN b.name, SUM(e.no) AS roads",
        "A | NULL ; B | 2 ; C | 5 ; D | 5 ; E | 13",
    ),
];

#[test]
fn the_cheapest_paths_are_found() {
    let roads = roads();
    for (text, wanted) in PATHS {
        let text = format!("MATCH (a {{name: 'A'}}) MATCH {text}");
        let found = listed(&rows(roads.held(), &text)).join(" ; ");
        assert_eq!(found, *wanted, "{text}");
    }
}

#[test]
fn a_cost_is_more_than_nothing() {
    let mut roads = roads();
    let why = "the COST of an edge wants a number that is more than zero";
    for (edge, cost) in [
        ("RAIL", "e.km"),
        ("ROAD", "0 - e.km"),
        ("ROAD", "'1'"),
        ("ROAD", "e.km * 1e300"),
    ] {
        let text = format!(
            "MATCH ANY CHEAPEST (a {{name: 'E'}})-[e:ROAD|RAIL COST CASE WHEN e IS LABELED {edge} \
             THEN {cost} ELSE 1 END]->+(b {{name: 'D'}}) RETURN b.name"
        );
        roads.gql_fails(&text, why);
    }
    // None that is not looked at is refused.
    let text = "MATCH ANY CHEAPEST (a {name: 'A'})-[e:ROAD|RAIL COST e.km]->+(b {name: 'B'}) \
                RETURN SUM(e.no) AS roads";
    assert_eq!(listed(&rows(roads.held(), text)), ["2"]);
}

#[test]
fn what_is_not_done_yet_is_refused() {
    let mut roads = roads();
    for (pattern, why) in [
        (
            "ANY CHEAPEST (a)-[e:ROAD COST e.km]->+(b)-[f:RAIL COST 1]->(c)",
            "",
        ),
        (
            "ANY CHEAPEST (a)-[e:ROAD COST e.km * t.high]->+(b)",
            "asks something of what is not beside it",
        ),
        (
            "ANY CHEAPEST (a)-[e:ROAD WHERE e.km < t.high COST e.km]->+(b)",
            "asks something of what is not beside it",
        ),
    ] {
        let text = format!("MATCH (t {{name: 'E'}}) MATCH {pattern} RETURN b.name");
        roads.gql_fails(&text, why);
    }
}

#[test]
fn what_a_transaction_wrote_counts() {
    let mut roads = roads();
    let find = "MATCH ANY CHEAPEST (a {name: 'A'})-[e:ROAD COST e.km]->+(d {name: 'D'}) \
                RETURN SUM(e.no) AS roads";
    let told = roads.told_together(&[
        "MATCH ()-[e:ROAD {no: 4}]->() SET e.km = 1",
        find,
        "MATCH (c {name: 'C'})-[e:ROAD]->(d) SET e.km = 0.1",
        find,
        "MATCH ()-[e:ROAD {no: 5}]->() DELETE e",
        find,
    ]);
    let told: Vec<_> = told.iter().map(|rows| listed(rows).join(" ; ")).collect();
    assert_eq!(told, ["4", "11", "4"]);
}

#[test]
fn a_search_asks_about_as_often_as_a_path_has_edges() {
    const LONG: usize = 8;
    let mut line = Asked::default();
    for no in 0..=LONG {
        line.writes(&format!("INSERT (:Stop {{no: {no}}})"));
    }
    for (from, to) in (0..LONG).zip(1..) {
        line.writes(&format!(
            "MATCH (a {{no: {from}}}), (b {{no: {to}}}) INSERT (a)-[:TO {{km: {to}}}]->(b)"
        ));
    }
    let held = line.held();
    let text = format!(
        "MATCH (a {{no: 0}}), (b {{no: {LONG}}}) \
         MATCH ANY CHEAPEST (a)-[e:TO COST e.km]->+(b) RETURN SUM(e.km) AS km"
    );
    let before = held.spreads();
    let answer = held.gql(&text, &BTreeMap::new()).unwrap();
    assert_eq!(listed(answer.rows()), ["36"]);
    let asked = held.spreads() - before;
    assert!(asked <= LONG, "{asked}");
}
