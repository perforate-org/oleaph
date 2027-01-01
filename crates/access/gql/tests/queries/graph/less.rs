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

/// The two numbers of a `row`.
fn numbers(row: &[Value]) -> [i64; 2] {
    match row {
        [Value::Int64(one), Value::Int64(other)] => [*one, *other],
        _ => panic!("{row:?}"),
    }
}
