//! Columns of nodes that are stored inline: the graph has them where it can,
//! and nobody who asks sees whether it could.

mod computed;
mod domains;
mod inline;

use std::collections::BTreeMap;

use oleaph_gql::{Broken, Fault, Sharing, Value};
use proptest::collection::vec;
use proptest::prelude::*;

use super::text;
use crate::graph::Failed;
use crate::graph::asked::Asked;

const ITEM: &str = "CREATE TABLE item (no INTEGER STORAGE INLINE PRIMARY KEY, name TEXT, \
                    much BIGINT STORAGE INLINE)";

/// Three items: one has all, one no name, and one only its number.
fn items() -> Asked {
    let mut asked = Asked::default();
    asked.does(ITEM);
    asked.changes("INSERT INTO item (no, name, much) VALUES (1, 'tea', 30), (2, NULL, 20)");
    asked.writes("INSERT (:item {no: 3})");
    asked
}

/// What each item has, by its number, as either language says.
fn all(asked: &Asked) -> Vec<Vec<Value>> {
    let rows = asked.sql("SELECT no, name, much FROM item ORDER BY no");
    let query = "MATCH (i:item) RETURN i.no, i.name, i.much ORDER BY i.no";
    assert_eq!(asked.gql(query), rows, "in the other language");
    rows
}

fn row(no: i32, name: Option<&str>, much: Option<i64>) -> Vec<Value> {
    let name = name.map_or(Value::Null, text);
    vec![
        Value::Int32(no),
        name,
        much.map_or(Value::Null, Value::Int64),
    ]
}

/// `asked` is told that what it goes by is too old.
const fn is_unlaid<T>(asked: &Result<T, Failed>) -> bool {
    matches!(
        asked,
        Err(Failed::Fault(Fault::Unlaid) | Failed::Broken(Broken::Fault(Fault::Unlaid)))
    )
}

#[test]
fn a_node_has_in_columns_what_is_stored_inline() {
    let mut asked = items();
    assert_eq!(asked.held().lying(), [1, 5]);
    let there = [
        row(1, Some("tea"), Some(30)),
        row(2, None, Some(20)),
        row(3, None, None),
    ];
    assert_eq!(all(&asked), there);
    assert_eq!(asked.sql("SELECT sum(much) FROM item").len(), 1);
    assert_eq!(
        asked.gql("MATCH (i:item) WHERE i.much > 20 RETURN i.name"),
        [[text("tea")]]
    );
    asked.changes("UPDATE item SET much = much + 1 WHERE no < 3");
    asked.changes("UPDATE item SET name = 'milk', much = NULL WHERE no = 2");
    assert_eq!(asked.held().lying(), [2, 4]);
    asked.writes("MATCH (i:item {no: 3}) SET i.much = 5, i.size = 'big'");
    let written = [
        row(1, Some("tea"), Some(31)),
        row(2, Some("milk"), None),
        row(3, None, Some(5)),
    ];
    assert_eq!(all(&asked), written);
    assert_eq!(asked.held().lying(), [3, 5]);
    let whole = asked.gql("MATCH (i:item {no: 3}) RETURN i");
    assert!(
        matches!(&whole[0][0], Value::Record(fields) if fields.len() == 3),
        "{whole:?}"
    );
    asked.changes("DELETE FROM item WHERE no = 1");
    assert_eq!(asked.held().lying(), [2, 3]);
}

#[test]
fn a_query_sees_what_it_wrote_in_columns() {
    let mut asked = items();
    let text = "MATCH (i:item) SET i.much = i.no * 2 \
                NEXT MATCH (i:item) WHERE i.much = 4 SET i.name = 'four' \
                NEXT MATCH (i:item {name: 'four'}) SET i.much = NULL";
    asked.writes(text);
    let there = [
        row(1, Some("tea"), Some(2)),
        row(2, Some("four"), None),
        row(3, None, Some(6)),
    ];
    assert_eq!(all(&asked), there);
}

#[test]
fn a_value_lies_where_its_type_says_whatever_the_node_is() {
    let mut asked = items();
    asked.does("CREATE TABLE other (no BIGINT STORAGE INLINE, much INTEGER)");
    asked.changes("INSERT INTO other (no, much) VALUES (1, 7)");
    // A column of one table is for what others and none have, too.
    asked.writes("INSERT (:loner {much: CAST(9 AS INT64)}), (:loner {name: 'x', much: 'nine'})");
    assert_eq!(asked.held().lying(), [4, 7]);
    let much = "MATCH (n) WHERE n.much IS NOT NULL RETURN CAST(n.much AS STRING) AS s ORDER BY s";
    let wanted = ["20", "30", "7", "9", "nine"].map(|said| [text(said)]);
    assert_eq!(asked.gql(much), wanted);
    // It keeps its own as it becomes another, and has another's.
    asked.writes("MATCH (n:loner {name: 'x'}) SET n.much = CAST(10 AS INT64)");
    asked.writes("MATCH (n:loner) REMOVE n:loner");
    assert_eq!(asked.held().lying(), [3, 8]);
}

#[test]
fn what_was_there_before_its_column_moves_when_it_is_written() {
    let mut asked = Asked::default();
    asked.writes("INSERT (:item {no: 1, much: 3}), (:item {no: 2, much: 4}), (:item {no: 3})");
    asked = asked.with(|held| held.indexed(["item", "much"], Sharing::Many));
    asked.does(
        "CREATE TABLE item (no BIGINT STORAGE INLINE, name TEXT, much BIGINT STORAGE INLINE)",
    );
    let lying = asked.held().lying();
    assert_eq!(lying[0] + lying[1], 5);
    let much = "MATCH (i:item) RETURN i.much ORDER BY i.no";
    let ints = |ints: [Option<i64>; 3]| ints.map(|int| [int.map_or(Value::Null, Value::Int64)]);
    assert_eq!(asked.gql(much), ints([Some(3), Some(4), None]));
    // What is written moves all that is in the record.
    asked.writes("MATCH (i:item {no: 1}) SET i.much = NULL");
    assert_eq!(asked.gql(much), ints([None, Some(4), None]));
    asked.writes("MATCH (i:item {no: 2}) SET i.name = 'four'");
    assert_eq!(asked.gql(much), ints([None, Some(4), None]));
    asked.writes("MATCH (i:item {no: 3}) SET i.much = 5");
    assert_eq!(asked.gql(much), ints([None, Some(4), Some(5)]));
    assert_eq!(asked.held().lying(), [1, 5]);
    assert_eq!(
        asked.gql("MATCH (i:item) WHERE i.much >= 5 RETURN i.no"),
        [[Value::Int64(3)]]
    );
}

#[test]
fn a_column_stays_for_what_it_has_once_it_is_declared_no_more() {
    let mut asked = items();
    let there = all(&asked);
    asked.does("ALTER TABLE item DROP COLUMN much");
    assert_eq!(asked.held().lying(), [1, 5]);
    asked.does("ALTER TABLE item ADD COLUMN much BIGINT");
    assert_eq!(all(&asked), there);
    asked.does("ALTER TABLE item ADD COLUMN at TIMESTAMPTZ STORAGE INLINE");
    asked
        .writes("MATCH (i:item {no: 1}) SET i.at = CAST('2026-12-25T00:00:00Z' AS ZONED DATETIME)");
    assert_eq!(asked.held().lying(), [1, 6]);
    // This one has no room in eight bytes.
    asked
        .writes("MATCH (i:item {no: 1}) SET i.at = CAST('1500-12-25T00:00:00Z' AS ZONED DATETIME)");
    assert_eq!(asked.held().lying(), [2, 5]);
    let years = "MATCH (i:item) WHERE i.at IS NOT NULL RETURN CAST(i.at AS STRING)";
    assert_eq!(asked.gql(years).len(), 1);
    asked.does("ALTER TABLE item ALTER COLUMN much TYPE INTEGER");
    let much = asked.gql("MATCH (i:item) RETURN i.much ORDER BY i.no");
    assert_eq!(
        much,
        [[Value::Int32(30)], [Value::Int32(20)], [Value::Null]]
    );
    asked.sql_fails(
        "ALTER TABLE item ADD COLUMN note TEXT STORAGE INLINE",
        "cannot be stored inline",
    );
}

#[test]
fn who_does_not_know_of_a_column_says_so() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no INTEGER, much BIGINT)");
    asked.changes("INSERT INTO item (no, much) VALUES (1, NULL)");
    let old = asked.held().catalog().clone();
    asked.does("ALTER TABLE item ADD COLUMN size INTEGER STORAGE INLINE");
    asked.changes("INSERT INTO item (no, much, size) VALUES (2, 4, 5)");
    let newer = asked.held().catalog().mark();
    let held = asked.held().by(old).marked(newer);
    let none = BTreeMap::new();
    for text in ["MATCH (i:item) RETURN i", "MATCH (i:item) RETURN i.much"] {
        assert!(is_unlaid(&held.gql(text, &none)), "{text}");
        assert!(is_unlaid(&held.spread(text, &none)), "{text}");
    }
    // What is in the record is nowhere else, and who is near it looks no
    // further.
    let there = held.spread("MATCH (i:item) RETURN i.no ORDER BY i.no", &none);
    assert_eq!(
        there.unwrap().rows(),
        [[Value::Int32(1)], [Value::Int32(2)]]
    );
    let many = held.gql("MATCH (i:item) RETURN count(*)", &none);
    assert_eq!(many.unwrap().rows(), [[Value::Int64(2)]]);
}

/// Something that is done to nodes, whatever they were before.
#[derive(Debug, Clone, Copy)]
enum Doing {
    Adding,
    Counting(Option<i8>),
    Sizing(Option<i8>),
    Naming,
    Telling,
    Joining,
    Leaving,
    Going,
}

impl Doing {
    /// It, done to the nodes whose number is `no`.
    fn told(self, no: u8) -> String {
        let int = |int: Option<i8>, kind: &str| {
            int.map_or_else(|| "NULL".to_owned(), |int| format!("CAST({int} AS {kind})"))
        };
        let set = match self {
            Self::Adding => {
                return format!("INSERT (:item {{no: {no}, much: 1}}), (:loner {{no: {no}}})");
            }
            Self::Counting(much) => format!("SET n.much = {}", int(much, "INT64")),
            Self::Sizing(size) => format!("SET n.size = {}", int(size, "INT32")),
            Self::Naming => "SET n.name = 'name'".to_owned(),
            // Another kind of value than the one that is declared.
            Self::Telling => {
                return format!(
                    "MATCH (n:loner&!item {{no: {no}}}) SET n.size = 'big', n.much = 'some'"
                );
            }
            Self::Joining => {
                return format!("MATCH (n:loner {{no: {no}}}) SET n.much = 2, n.size = 3, n:item");
            }
            Self::Leaving => "REMOVE n:item SET n:loner".to_owned(),
            Self::Going => "DELETE n".to_owned(),
        };
        let of = if matches!(self, Self::Leaving) {
            "n:item"
        } else {
            "n:item|loner"
        };
        format!("MATCH ({of} {{no: {no}}}) {set}")
    }
}

fn doing() -> impl Strategy<Value = Doing> {
    prop_oneof![
        3 => Just(Doing::Adding),
        2 => any::<Option<i8>>().prop_map(Doing::Counting),
        2 => any::<Option<i8>>().prop_map(Doing::Sizing),
        1 => Just(Doing::Naming),
        2 => Just(Doing::Telling),
        1 => Just(Doing::Joining),
        1 => Just(Doing::Leaving),
        1 => Just(Doing::Going),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 24,
        max_shrink_time: 20_000,
        ..ProptestConfig::default()
    })]

    #[test]
    fn nobody_sees_where_a_node_has_what(
        before in vec((doing(), 0_u8..3), 0..8),
        after in vec((doing(), 0_u8..3), 1..16),
    ) {
        let [plain, inline] = ["", "STORAGE INLINE"].map(|stored| {
            let mut asked = Asked::default();
            asked.does(&format!("CREATE TABLE item (no BIGINT, much BIGINT {stored})"));
            asked = asked.with(|held| held.indexed(["item", "much"], Sharing::Many));
            for (doing, no) in &before {
                asked.writes(&doing.told(*no));
            }
            asked.does(&format!("ALTER TABLE item ADD COLUMN size INTEGER {stored}"));
            let mut seen = Vec::new();
            let mut found = Vec::new();
            for (doing, no) in &after {
                asked.writes(&doing.told(*no));
                seen.push(asked.gql(
                    "MATCH (n) RETURN n.no, CAST(n.much AS STRING) AS a, \
                     CAST(n.size AS STRING) AS b, n.name, n IS LABELED item AS c \
                     ORDER BY n.no, a, b, n.name, c",
                ));
                found.extend(
                    [
                        "n.much > 0",
                        "n.much <= 1.5 AND n.no >= 1",
                        "n.much = 1",
                        "5 < n.size",
                        "n.size >= -3 AND n.size < 3 AND n.much <> 1",
                        "n.much < 1 OR n.size > 1",
                    ]
                    .map(|so| {
                        asked.gql(&format!(
                            "MATCH (n:item) WHERE {so} RETURN n.no, n.much, n.size \
                             ORDER BY n.no, n.much, n.size"
                        ))
                    }),
                );
            }
            ((seen, found), asked.held().lying())
        });
        prop_assert_eq!(plain.0, inline.0);
        prop_assert_eq!(plain.1[1], 0);
        prop_assert_eq!(plain.1[0], inline.1[0] + inline.1[1]);
    }
}

#[test]
fn those_out_of_bounds_take_no_effort() {
    let mut asked = Asked::default();
    asked.does(
        "CREATE TABLE item (no BIGINT, much BIGINT STORAGE INLINE, size REAL STORAGE INLINE)",
    );
    for no in 0..100 {
        asked.writes(&format!(
            "INSERT (:item {{no: {no}, much: {no}, size: {no}.5}})"
        ));
    }
    let strained = |so: &str| {
        let text = format!("MATCH (i:item) WHERE {so} RETURN i.no ORDER BY i.no");
        let (rows, strained) = asked.held().effort(&text);
        assert_eq!(rows, asked.gql(&text), "{so}");
        (rows.len(), strained)
    };
    for so in [
        "i.much > 98",
        "99 <= i.much",
        "i.much >= 40 AND i.much < 41",
        "i.much = 40 + 1",
        "i.much > 96.5 AND i.size < 98",
        "i.size < 1.5",
    ] {
        let (rows, strained) = strained(so);
        assert_eq!((rows, strained), (1, 0), "{so}");
    }
    // Nothing tells of these at once.
    for so in [
        "i.no > 97",
        "i.much <> 1 AND i.no = 5",
        "i.much > i.no - 1 AND i.no = 7",
    ] {
        assert_eq!(strained(so).1, 1, "{so}");
    }
}

/// A node of no table beside the table `item`, whose column of floats is stored
/// as `how` says: under the same name it has `odd`, which the table refuses.
fn odd_one(how: &str, odd: f64) -> Asked {
    let mut asked = Asked::default();
    asked.does(&format!("CREATE TABLE item (size DOUBLE PRECISION{how})"));
    asked.writes("INSERT (:loose {no: 1, size: 1.5}), (:loose {no: 2, size: 9.5})");
    let given = BTreeMap::from([("odd".to_owned(), Value::Float64(odd))]);
    let text = "INSERT (:loose {no: 3, size: $odd})";
    let _written = asked.held_mut().edit(text, &given).unwrap();
    asked
}

/// Neither how a property is stored nor who reads it shows in the answer.
#[test]
fn what_compares_with_nothing_fails_a_query_however_it_is_stored() {
    let odd = [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
    let all = odd.map(|odd| ["", " STORAGE INLINE"].map(|how| odd_one(how, odd)));
    for asked in all.iter().flatten() {
        for so in ["< 5", "<= 5", "> 5", ">= 5", "= 9.5", "<> 9.5"] {
            let text = format!("MATCH (i:loose) WHERE i.size {so} RETURN i.no");
            let (one, _) = asked.held().at_one_shard(&text);
            let apart = asked.held().gql(&text, &BTreeMap::new());
            for answer in [one, apart] {
                let told = answer.unwrap_err().to_string();
                assert_eq!(told, "incomparable values", "{so}");
            }
        }
    }
}
