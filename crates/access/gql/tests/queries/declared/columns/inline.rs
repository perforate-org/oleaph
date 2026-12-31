//! Columns of edges that are stored inline: the graph has them with the edge
//! where it can, and nobody who asks sees whether it could.

use std::collections::BTreeMap;

use futures_util::FutureExt as _;
use oleaph_gql::{Bond, Broken, End, Fault, Parsed, Query, Sharing, Value};

use crate::graph::asked::Asked;
use crate::graph::{Failed, Held};

/// Two rows between which edges go that say when.
fn two() -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE person (no INTEGER PRIMARY KEY)");
    asked.does(
        "CREATE EDGE TABLE met (FROM person TO person, \
         at TIMESTAMPTZ STORAGE INLINE)",
    );
    asked.writes("INSERT (:person {no: 1}), (:person {no: 2})");
    asked
}

/// Has the first meet the second at each of `times`, by a query each.
fn meet(asked: &mut Asked, times: &[&str]) {
    for time in times {
        asked.writes(&format!(
            "MATCH (a:person {{no: 1}}), (b:person {{no: 2}}) \
             INSERT (a)-[:met {{at: {}}}]->(b)",
            moment(time)
        ));
    }
}

fn moment(time: &str) -> String {
    format!("CAST('{time}' AS ZONED DATETIME)")
}

/// How many edges there are that carry their properties, and how many whose
/// properties are kept apart.
fn carriers(asked: &Asked, label: &str) -> [usize; 2] {
    let label = asked.held().catalog().edge_label(&label.parse().unwrap());
    let nodes = asked.held().nodes().iter();
    let edges = nodes.flat_map(|node| asked.held().told_edges(*node, label.unwrap()));
    let (packed, numbered): (Vec<_>, Vec<_>) =
        edges.partition(|(edge, _)| matches!(edge, Bond::Packed(..)));
    [packed.len(), numbered.len()]
}

#[test]
fn who_finds_nothing_by_an_old_number_says_there_are_newer_ones() {
    let mut asked = two();
    let id = asked.gql("MATCH (p:person {no: 1}) RETURN ELEMENT_ID(p)");
    let [Value::Uint64(id)] = *id.concat() else {
        panic!("{id:?} is no number");
    };
    let old = asked.held().catalog().clone();
    asked.does("DROP TABLE met");
    asked.does("CREATE EDGE TABLE met (FROM person TO person, no BIGINT STORAGE INLINE)");
    let text = format!("MATCH (p)-[m:met]->() WHERE ELEMENT_ID(p) = {id} RETURN m.at");
    let parsed = Parsed::gql(&text).unwrap();
    let mark = |held: &Held, catalog| {
        let query = Query::new(&parsed, catalog, &BTreeMap::new()).unwrap();
        let found = query.run(held).now_or_never().unwrap().unwrap();
        found.mark()
    };
    let held = asked.held();
    assert_eq!(mark(held, &old), Some(held.catalog().mark()));
    asked.writes("MATCH (a:person {no: 1}), (b:person {no: 2}) INSERT (a)-[:met {no: 5}]->(b)");
    assert_eq!(
        mark(asked.held(), asked.held().catalog()),
        None,
        "one that finds some asks no more"
    );
}

/// When they met, the first time first, as either language says.
fn times(asked: &Asked) -> Vec<String> {
    let query = "MATCH ()-[m:met]->() RETURN CAST(m.at AS STRING) ORDER BY m.at";
    let shown = |rows: Vec<Vec<Value>>| -> Vec<String> {
        let rows = rows.into_iter().map(|row| match row.as_slice() {
            [Value::Text(time)] => time.clone(),
            other => format!("{other:?}"),
        });
        rows.collect()
    };
    let times = shown(asked.gql(query));
    let sql = asked.sql("SELECT CAST(at AS TEXT) FROM met ORDER BY at");
    assert_eq!(shown(sql).len(), times.len(), "in SQL");
    times
}

const FIRST: &str = "2026-12-24T01:02:03.000000004Z";
const SECOND: &str = "2026-12-24T01:02:03.000000005Z";
const THIRD: &str = "2026-12-25T00:00:00Z";

/// How many of the edges there are, told by how many rows they make.
fn counted(asked: &Asked) -> Vec<Vec<Value>> {
    asked.gql("MATCH ()-[:met]->() RETURN count(*)")
}

#[test]
fn an_edge_carries_what_is_stored_inline() {
    let mut asked = two();
    meet(&mut asked, &[SECOND, FIRST]);
    assert_eq!(carriers(&asked, "met"), [2, 0]);
    let when = times(&asked);
    assert_eq!(when.len(), 2);
    assert!(when[0] < when[1], "{when:?}");
    let one = format!(
        "MATCH ()-[m:met {{at: {}}}]->() RETURN count(*)",
        moment(FIRST)
    );
    assert_eq!(asked.gql(&one), [[Value::Int64(1)]]);
}

#[test]
fn edges_alike_stay_as_many_as_there_are() {
    let mut asked = two();
    meet(&mut asked, &[FIRST, FIRST, FIRST]);
    assert_eq!(carriers(&asked, "met"), [1, 2], "one of those alike");
    // Of two that come at once, either may carry it.
    let twice = format!(
        "MATCH (a:person {{no: 2}}), (b:person {{no: 1}}) \
         INSERT (a)-[:met {{at: {at}}}]->(b), (a)-[:met {{at: {at}}}]->(b)",
        at = moment(FIRST)
    );
    asked.writes(&twice);
    assert_eq!(carriers(&asked, "met"), [2, 3]);
    assert_eq!(times(&asked).len(), 5);
    assert_eq!(counted(&asked), [[Value::Int64(5)]]);
    asked.writes("MATCH (:person {no: 1})-[m:met]->() LIMIT 1 DELETE m");
    assert_eq!(times(&asked).len(), 4);
    asked.writes("MATCH ()-[m:met]->() DELETE m");
    assert_eq!(carriers(&asked, "met"), [0, 0]);
    assert_eq!(counted(&asked), [[Value::Int64(0)]]);
}

#[test]
fn what_an_edge_carries_changes() {
    let mut asked = two();
    meet(&mut asked, &[FIRST, SECOND]);
    // The first becomes like the second.
    let set = |of: &str, to: &str| {
        let [of, to] = [of, to].map(moment);
        format!("MATCH ()-[m:met {{at: {of}}}]->() SET m.at = {to}")
    };
    asked.writes(&set(SECOND, THIRD));
    assert_eq!(carriers(&asked, "met"), [2, 0]);
    asked.writes(&set(FIRST, THIRD));
    assert_eq!(carriers(&asked, "met"), [1, 1]);
    // What it is not declared to have has no room with it.
    asked.writes("MATCH ()-[m:met]->() SET m.where = 'here'");
    assert_eq!(carriers(&asked, "met"), [0, 2]);
    assert_eq!(counted(&asked), [[Value::Int64(2)]]);
    asked.writes("MATCH ()-[m:met]->() REMOVE m.where");
    assert_eq!(times(&asked).len(), 2);
    asked.writes("MATCH ()-[m:met]->() DELETE m");
    meet(&mut asked, &[FIRST, SECOND]);
    // Each takes the place of the other.
    asked.writes(&format!(
        "MATCH ()-[m:met]->() SET m.at = CASE WHEN m.at = {} THEN {} ELSE {} END",
        moment(FIRST),
        moment(SECOND),
        moment(FIRST),
    ));
    assert_eq!(carriers(&asked, "met"), [2, 0]);
    asked.writes("MATCH ()-[m:met]->() REMOVE m.at");
    assert_eq!(carriers(&asked, "met"), [0, 0], "they have nothing");
    assert_eq!(
        asked.gql("MATCH ()-[m:met]->() RETURN count(*)"),
        [[Value::Int64(2)]]
    );
}

//= docs/tables.md#columns-inside-the-edge
//# Values outside are kept apart, as are those of a second edge that has the
//# same ends and the same value.
#[test]
fn what_does_not_fit_is_kept_apart() {
    let mut asked = two();
    meet(
        &mut asked,
        &["1500-01-01T00:00:00Z", "2500-01-01T00:00:00Z"],
    );
    assert_eq!(carriers(&asked, "met"), [0, 2]);
    meet(&mut asked, &["2026-12-24T01:02:03+09:00"]);
    assert_eq!(times(&asked).len(), 3);
}

#[test]
fn an_index_tells_of_edges_that_carry_what_they_have() {
    for end in [None, Some(End::From), Some(End::To)] {
        let mut asked = two();
        meet(&mut asked, &[FIRST]);
        asked = asked.with(|held| match end {
            None => held.indexed(["met", "at"], Sharing::Many),
            Some(end) => held.indexed_at(end, ["met", "at"]),
        });
        assert!(asked.held().is_indexed_right());
        meet(&mut asked, &[SECOND, THIRD, THIRD]);
        assert_eq!(carriers(&asked, "met"), [3, 1]);
        let since = |from: &str| {
            format!(
                "MATCH (:person {{no: 1}})-[m:met]->() WHERE m.at >= {} RETURN count(*)",
                moment(from)
            )
        };
        for (from, many) in [(FIRST, 4), (SECOND, 3), (THIRD, 2)] {
            assert_eq!(asked.gql(&since(from)), [[Value::Int64(many)]], "{end:?}");
        }
        let last = "MATCH (:person {no: 1})-[m:met]->(b) \
                    RETURN b.no ORDER BY m.at DESC LIMIT 1";
        assert_eq!(asked.gql(last), [[Value::Int32(2)]]);
        asked.writes(&format!(
            "MATCH ()-[m:met {{at: {}}}]->() DELETE m",
            moment(THIRD)
        ));
        asked.writes("MATCH ()-[m:met]->() SET m.at = NULL");
    }
}

#[test]
fn columns_share_the_room_of_an_edge() {
    let mut asked = two();
    asked.does(
        "CREATE EDGE TABLE rated (FROM person TO person, \
         stars SMALLINT STORAGE INLINE, day DATE STORAGE INLINE, \
         again BOOLEAN STORAGE INLINE, note TEXT)",
    );
    asked.changes(
        "INSERT INTO rated (src, dst, stars, day, again) \
                   SELECT a.no, b.no, -3, CAST('1969-12-31' AS DATE), TRUE \
                   FROM person a, person b WHERE a.no = 1 AND b.no = 2",
    );
    assert_eq!(carriers(&asked, "rated"), [1, 0]);
    let stars = asked.gql("MATCH ()-[r:rated]->() RETURN r.stars, r.again, r.note");
    assert_eq!(stars, [[Value::Int16(-3), Value::Bool(true), Value::Null]]);
    asked.writes("MATCH ()-[r:rated]->() SET r.note = 'fine'");
    assert_eq!(
        carriers(&asked, "rated"),
        [0, 1],
        "one has all of them or none"
    );
    for (column, why) in [
        ("name TEXT STORAGE INLINE", "cannot be stored inline"),
        (
            "at TIMESTAMPTZ STORAGE INLINE, no INTEGER STORAGE INLINE",
            "take more than 8 bytes",
        ),
    ] {
        let create = format!("CREATE EDGE TABLE wide (FROM person TO person, {column})");
        asked.sql_fails(&create, why);
    }
}

#[test]
fn a_table_that_comes_again_has_its_own_way() {
    let mut asked = two();
    meet(&mut asked, &[FIRST]);
    asked.sql_fails("ALTER TABLE met ADD COLUMN no INTEGER STORAGE INLINE", "");
    asked.writes("MATCH ()-[m:met]->() DELETE m");
    let old = asked.held().catalog().clone();
    asked.does("DROP TABLE met");
    asked.does(
        "CREATE EDGE TABLE met (FROM person TO person, \
         no INTEGER STORAGE INLINE)",
    );
    asked.writes("MATCH (a:person {no: 1}), (b:person {no: 2}) INSERT (a)-[:met {no: 7}]->(b)");
    assert_eq!(carriers(&asked, "met"), [1, 0]);
    assert_eq!(
        asked.gql("MATCH ()-[m:met]->() RETURN m.no"),
        [[Value::Int32(7)]]
    );
    // Whoever knows only the old one finds none of the new, not another value.
    let met = asked
        .held()
        .by(old)
        .gql("MATCH ()-[m:met]->() RETURN m.at", &BTreeMap::new());
    assert!(met.unwrap().rows().is_empty());
}

#[test]
fn who_does_not_know_how_an_edge_has_its_properties_says_so() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE person (no INTEGER PRIMARY KEY)");
    asked.writes("INSERT (a:person {no: 1})-[:met {no: 1}]->(b:person {no: 2})");
    let old = asked.held().catalog().clone();
    asked.does("CREATE EDGE TABLE met (FROM person TO person, no BIGINT STORAGE INLINE)");
    asked.writes("MATCH (a:person {no: 1}), (b:person {no: 2}) INSERT (b)-[:met {no: 5}]->(a)");
    assert_eq!(carriers(&asked, "met"), [1, 1]);
    let held = asked.held().by(old);
    let none = BTreeMap::new();
    let failed = held.gql("MATCH ()-[m:met]->() RETURN m.no", &none);
    assert!(
        matches!(
            &failed,
            Err(Failed::Fault(Fault::Unlaid) | Failed::Broken(Broken::Fault(Fault::Unlaid)))
        ),
        "{failed:?}"
    );
    let many = held.gql("MATCH ()-[m:met]->() RETURN count(*)", &none);
    assert_eq!(many.unwrap().rows(), [[Value::Int64(2)]]);
}

#[test]
fn what_an_edge_has_with_it_stays_as_it_is_declared() {
    let mut asked = two();
    asked.does(
        "CREATE EDGE TABLE rated (FROM person TO person, \
         stars SMALLINT STORAGE INLINE, price INTEGER)",
    );
    for how in ["TYPE INTEGER", "SET NOT NULL"] {
        asked.sql_fails(
            &format!("ALTER TABLE rated ALTER COLUMN stars {how}"),
            "stored inline already",
        );
    }
    // What is in the record may be another, and so may what is only for new
    // edges.
    asked.does("ALTER TABLE rated ALTER COLUMN price TYPE BIGINT");
    asked.does("ALTER TABLE rated ALTER COLUMN price SET NOT NULL");
    asked.does("ALTER TABLE rated ALTER COLUMN stars SET DEFAULT 5");
}
