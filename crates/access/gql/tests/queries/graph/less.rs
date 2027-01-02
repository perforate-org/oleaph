//! Answers that there is no room for at once.

use std::collections::BTreeMap;

use oleaph_gql::Value;
use oleaph_shares::Room;

use crate::written::people;

/// How many entries lists have.
const MANY: i64 = 300;

/// Queries that come to many rows, and how many.
const LONG: &[(&str, i64)] = &[
    // Neither list goes by the other.
    ("FOR i IN $all FOR j IN $all RETURN i, j", MANY * MANY),
    // One row leads to all of them.
    (
        "MATCH (n:Admin) FOR i IN $all FOR j IN [i] FOR k IN $all RETURN i, k",
        MANY * MANY,
    ),
    (
        "FOR i IN $all FOR j IN $all RETURN i, j OFFSET 7000 LIMIT 8000",
        8000,
    ),
    (
        "MATCH (n:Admin) FOR i IN $all MATCH (m:Person) LIMIT 200 FOR k IN $all RETURN i, k",
        200 * MANY,
    ),
];

#[test]
fn pages_need_less_room_than_an_answer() {
    let all = Value::List((0..MANY).map(Value::Int64).collect());
    let given = BTreeMap::from([("all".to_owned(), all)]);
    let (held, _known) = people();
    for (text, count) in LONG {
        let [whole, paged] = held.in_room(text, &given, &Room::for_most(3 << 20));
        assert!(whole.is_err(), "{text}");
        let mut paged = paged.unwrap_or_else(|error| panic!("{text}: {error:?}"));
        assert_eq!(i64::try_from(paged.len()), Ok(*count), "{text}");
        if text.contains("LIMIT") {
            continue;
        }
        paged.sort_by_key(|row| numbers(row));
        let pairs = (0..MANY).flat_map(|i| (0..MANY).map(move |j| [i, j]));
        assert!(paged.iter().map(|row| numbers(row)).eq(pairs), "{text}");
    }
}

//= docs/protection.md#memory-for-requests
//# What a query reads next comes to 64 MiB at most, unless one row alone is larger.
#[test]
fn large_rows_are_read_a_few_at_a_time() {
    let (mut held, _known) = people();
    let all = Value::List((0..70).map(Value::Int64).collect());
    let long = Value::Text("x".repeat(1 << 20));
    let given = BTreeMap::from([("all".to_owned(), all), ("long".to_owned(), long)]);
    let made = held.edit("FOR i IN $all INSERT (:Long {at: i, long: $long})", &given);
    let _made = made.unwrap();
    let text = "MATCH (n:Long) WHERE CHAR_LENGTH(n.long) > 9 RETURN n.at, 1";
    let kept = (0..70).map(|at| [at, 1]);
    for rows in held.in_room(text, &BTreeMap::new(), &Room::for_most(300 << 20)) {
        let mut rows: Vec<_> = rows.unwrap().iter().map(|row| numbers(row)).collect();
        rows.sort_unstable();
        assert!(rows.into_iter().eq(kept.clone()));
    }
    // Each row is changed where all of them are.
    let changed = held.edit("MATCH (n:Long) SET n.at = n.at + 1", &BTreeMap::new());
    let _changed = changed.unwrap();
    let largest = held.largest();
    assert!((30 << 20..=64 << 20).contains(&largest), "{largest}");
}

/// The two numbers of a `row`.
fn numbers(row: &[Value]) -> [i64; 2] {
    match row {
        [Value::Int64(one), Value::Int64(other)] => [*one, *other],
        _ => panic!("{row:?}"),
    }
}
