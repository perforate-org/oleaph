//! Columns of vectors, and the rows nearest to one: `ORDER BY v <-> '[…]' LIMIT n`.

use std::collections::BTreeMap;

use leaph_gql::Value;
use oleaph_gql::Text;
use proptest::prelude::*;

use crate::graph::asked::{Asked, listed};

/// Each operator, and the class of an index that has rows in its order.
const BY: [(&str, &str); 3] = [
    ("<->", "vector_l2_ops"),
    ("<#>", "vector_ip_ops"),
    ("<=>", "vector_cosine_ops"),
];

/// Items with a vector each, but for two: one has none, and one points nowhere. They
/// have an index for each of `by`, an operator and the class that is for it.
fn items(by: &[(&str, &str)]) -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE owner (id INTEGER PRIMARY KEY, name TEXT, likes vector(2))");
    asked
        .does("CREATE TABLE item (id INTEGER PRIMARY KEY, owner INTEGER, no INTEGER, v vector(2))");
    for (_, class) in by {
        asked.does(&format!(
            "CREATE INDEX ON item USING hnsw (v {class}) INCLUDE (owner)"
        ));
    }
    for values in [
        "(1, 'ada', '[1,1]')",
        "(2, 'bob', '[-1,0]')",
        "(3, 'cyd', NULL)",
    ] {
        asked.changes(&format!("INSERT INTO owner VALUES {values}"));
    }
    for values in [
        "(1, 1, 7, '[1,0]')",
        "(2, 1, 8, '[3,4]')",
        "(3, 2, 7, '[0,2]')",
        "(4, 2, 8, '[-5,0]')",
        "(5, NULL, 7, NULL)",
        "(6, 1, 8, '[0,0]')",
        "(7, 2, 7, '[0.5,-3]')",
    ] {
        asked.changes(&format!("INSERT INTO item VALUES {values}"));
    }
    asked
}

/// What `text` comes to.
fn told(asked: &Asked, text: &str) -> String {
    listed(&asked.sql(text)).join(" ; ")
}

/// What the nearest rows are asked for by, and whether an index finds them.
const NEAREST: [(&str, bool); 23] = [
    (
        "SELECT id FROM item ORDER BY v {} '[1,1]', id LIMIT 2",
        true,
    ),
    (
        "SELECT id FROM item ORDER BY '[1,1]' {} v, id LIMIT 1",
        true,
    ),
    (
        "SELECT id FROM item ORDER BY v {} '[1,1]', id LIMIT 7",
        true,
    ),
    (
        "SELECT id, v {} '[2,1]' AS far FROM item ORDER BY far, id LIMIT 3",
        true,
    ),
    (
        "SELECT id FROM item ORDER BY v {} '[1,1]', id LIMIT 2 OFFSET 3",
        true,
    ),
    (
        "SELECT id FROM item WHERE owner = 2 ORDER BY v {} '[1,1]', id LIMIT 2",
        true,
    ),
    (
        "SELECT id FROM item WHERE no = 8 ORDER BY v {} '[1,1]', id LIMIT 2",
        true,
    ),
    (
        "SELECT i.id, o.name FROM item i JOIN owner o ON o.id = i.owner \
                 ORDER BY i.v {} '[1,1]', i.id LIMIT 3",
        true,
    ),
    (
        "SELECT id FROM item WHERE id <> 1 \
                 ORDER BY v {} (SELECT v FROM item WHERE id = 1), id LIMIT 2",
        true,
    ),
    (
        "WITH q AS (SELECT '[1,1]'::vector AS e) \
                 SELECT i.id FROM item i, q ORDER BY i.v {} q.e, i.id LIMIT 2",
        true,
    ),
    // Which of several owners is meant is known of no row of the items.
    (
        "SELECT i.id FROM item i, owner o WHERE o.id < 3 \
                 ORDER BY i.v {} o.likes, i.id, o.id LIMIT 3",
        false,
    ),
    (
        "SELECT o.id, n.id FROM owner o, LATERAL (SELECT i.id FROM item i \
                 ORDER BY i.v {} o.likes, i.id LIMIT 2) n ORDER BY o.id, n.id",
        true,
    ),
    // What it is to be near to is found only once the item is.
    (
        "SELECT i.id, o.id FROM item i JOIN owner o ON o.id = i.owner \
                 ORDER BY i.v {} o.likes, i.id LIMIT 3",
        false,
    ),
    (
        "SELECT i.id, o.id FROM item i LEFT JOIN owner o ON o.id = i.owner \
                 ORDER BY i.v {} o.likes, i.id LIMIT 3",
        false,
    ),
    (
        "SELECT i.id, o.id FROM item i LEFT JOIN owner o ON o.id < 3 \
                 ORDER BY i.v {} '[1,1]', i.id, o.id LIMIT 3",
        false,
    ),
    (
        "SELECT i.id, o.likes FROM item i, LATERAL (SELECT likes FROM owner \
                 WHERE id = i.owner) o ORDER BY i.v {} o.likes, i.id LIMIT 3",
        false,
    ),
    (
        "WITH q AS (SELECT likes FROM owner WHERE id < 3) \
                 SELECT i.id FROM item i, q ORDER BY i.v {} q.likes, i.id, q.likes LIMIT 3",
        false,
    ),
    (
        "SELECT id FROM item i ORDER BY v {} \
                 (SELECT likes FROM owner o WHERE o.id = i.owner), id LIMIT 3",
        false,
    ),
    (
        "WITH q AS (SELECT max(id) AS id FROM owner WHERE likes IS NOT NULL) \
                 SELECT i.id FROM item i, q ORDER BY i.v {} '[1,1]', i.id + q.id LIMIT 2",
        true,
    ),
    // From nothing, each is as far as the others.
    (
        "SELECT id FROM item ORDER BY v {} NULL::vector, id LIMIT 2",
        false,
    ),
    // These are not in the order of an index.
    (
        "SELECT id FROM item ORDER BY v {} '[1,1]' DESC, id LIMIT 2",
        false,
    ),
    (
        "SELECT id FROM item ORDER BY v {} '[1,1]' NULLS FIRST, id LIMIT 2",
        false,
    ),
    ("SELECT id FROM item ORDER BY v {} '[1,1]', id", false),
];

#[test]
fn the_nearest_rows_are_those_of_a_look_at_all() {
    let [plain, indexed] = [&[], &BY[..]].map(items);
    for (operator, _) in BY {
        for (query, counted) in NEAREST {
            let query = query.replace("{}", operator);
            let before = indexed.held().best();
            assert_eq!(told(&indexed, &query), told(&plain, &query), "{query}");
            let is_asked = indexed.held().best() > before;
            assert_eq!(is_asked, counted, "{query}");
        }
    }
    assert_eq!(
        told(
            &indexed,
            "SELECT id, v <-> '[1,1]' FROM item ORDER BY v <-> '[1,1]', id LIMIT 3"
        ),
        "1 | 1 ; 3 | 1.4142135623730951 ; 6 | 1.4142135623730951"
    );
}

#[test]
fn what_an_index_keeps_beside_a_vector_is_asked_of_it() {
    let asked = items(&BY);
    let query = "SELECT id FROM item WHERE owner = 2 ORDER BY v <-> '[1,1]' LIMIT 2";
    assert_eq!(
        asked.explained(query),
        "\
Limit
  Limit: 2
  ->  Sort
        Sort Key: (item.v <-> ('[1,1]')::vector)
        ->  Limit
              Limit: 2
              ->  Incremental Sort
                    Sort Key: (item.v <-> ('[1,1]')::vector)
                    ->  Index Scan using item_v_owner_idx on item
                          Index Cond: (item.owner = 2)
                          Order By: (item.v <-> ('[1,1]')::vector)
                          Filter: (item.owner = 2)"
    );
}

/// Those of [`items`], and many more that are ever farther.
fn many() -> Asked {
    let mut asked = items(&BY);
    for id in 10..90 {
        let (owner, no) = if id < 50 { (1, 7) } else { (2, id % 2) };
        asked.changes(&format!(
            "INSERT INTO item VALUES ({id}, {owner}, {no}, '[{id},{id}]')"
        ));
    }
    asked
}

#[test]
fn an_index_is_asked_once_for_a_few_of_many() {
    let asked = many();
    for (query, wanted) in [
        (
            "SELECT id FROM item ORDER BY v <-> '[1,1]', id LIMIT 2",
            "1 ; 3",
        ),
        // The index tells of none of another owner.
        (
            "SELECT id FROM item WHERE owner = 2 AND no = 1 ORDER BY v <-> '[1,1]', id LIMIT 2",
            "51 ; 53",
        ),
    ] {
        let before = asked.held().best();
        assert_eq!(told(&asked, query), wanted, "{query}");
        // It is read once whole, and once a part at a time.
        assert_eq!(asked.held().best() - before, 2, "{query}");
    }
}

#[test]
fn an_index_is_asked_for_more_as_long_as_it_has_more() {
    let asked = many();
    for (query, wanted, looks) in [
        // Of 10, 40 and 160 at most, asked of it whole and a part at a time.
        (
            "SELECT id FROM item WHERE no = 1 ORDER BY v <-> '[1,1]', id LIMIT 2",
            "51 ; 53",
            [6, 0],
        ),
        // Once it has told of all that it has, the others are looked at.
        (
            "SELECT id FROM item WHERE no = 9 ORDER BY v <-> '[1,1]', id LIMIT 2",
            "",
            [6, 2],
        ),
    ] {
        let counts = || [asked.held().best(), asked.held().scans()];
        let before = counts();
        assert_eq!(told(&asked, query), wanted, "{query}");
        let after = counts();
        let looked = [0, 1].map(|at| after[at] - before[at]);
        assert_eq!(looked, looks, "{query}");
    }
}

#[test]
fn what_a_transaction_writes_is_among_the_nearest() {
    let mut asked = items(&BY);
    let query = "SELECT id FROM item ORDER BY v <-> '[1,1]', id LIMIT 2";
    let told = asked.told_together(&[
        "INSERT INTO item VALUES (8, 1, 7, '[1,1]')",
        query,
        "UPDATE item SET v = '[9,9]' WHERE id = 1",
        query,
        "DELETE FROM item WHERE id = 8",
        query,
        "DELETE FROM item WHERE id = 3",
        query,
    ]);
    let told: Vec<_> = told.iter().map(|rows| listed(rows).join(" ; ")).collect();
    assert_eq!(told, ["8 ; 1", "8 ; 3", "3 ; 6", "6 ; 2"]);
}

#[test]
fn a_vector_of_another_length_is_refused_with_an_index_or_without() {
    for by in [&[], &BY[..]] {
        let mut asked = items(by);
        asked.query_fails(
            "SELECT id FROM item ORDER BY v <-> '[1]' LIMIT 1",
            "different vector dimensions 2 and 1",
        );
        asked.change_fails(
            "INSERT INTO item VALUES (9, 1, 1, '[1,2,3]')",
            "expected 2 dimensions, not 3",
        );
        asked.agrees(&[
            ("SELECT v FROM item WHERE id = 7", "[0.5,-3]"),
            (
                "SELECT sum(v), avg(v) FROM item WHERE owner = 1",
                "[4,4] | [1.3333334,1.3333334]",
            ),
        ]);
    }
}

#[test]
fn what_no_index_has_the_vectors_of_is_refused() {
    let mut asked = items(&[]);
    asked.does("CREATE TABLE loose (id INTEGER PRIMARY KEY, v vector, name TEXT)");
    for (text, why) in [
        (
            "CREATE INDEX ON item USING hnsw (v vector_l1_ops)",
            "vector_l1_ops",
        ),
        ("CREATE INDEX ON item USING hnsw (owner)", "no vectors"),
        ("CREATE INDEX ON item USING hnsw (none)", "none"),
        ("CREATE INDEX ON loose USING hnsw (v)", "how many numbers"),
        ("CREATE INDEX ON item (v)", "a column of this type"),
        (
            "CREATE INDEX ON item USING hnsw (v) INCLUDE (v)",
            "includes a column of this type",
        ),
        ("CREATE TABLE no (v vector(2) PRIMARY KEY)", "this type"),
    ] {
        asked.sql_fails(text, why);
    }
}

/// A vector of few numbers, as SQL writes it, or NULL.
fn vector() -> impl Strategy<Value = String> {
    let number = -3_i32..4;
    let some = (number.clone(), number).prop_map(|(x, y)| format!("'[{x},{y}]'"));
    prop_oneof![1 => Just("NULL".to_owned()), 9 => some]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    /// Whichever rows there are, an index changes nothing of what a query comes to.
    #[test]
    fn an_index_changes_no_answer(
        rows in prop::collection::vec((vector(), 0_i32..3, 0_i32..3), 0..30),
        asks in prop::collection::vec(
            (vector(), 0_usize..3, 1_usize..12, prop::option::of(0_i32..3), prop::option::of(0_i32..3)),
            1..5,
        ),
    ) {
        let made = |by: &[(&str, &str)]| {
            let mut asked = Asked::default();
            asked.does("CREATE TABLE item (id INTEGER PRIMARY KEY, a INTEGER, b INTEGER, v vector(2))");
            for (_, class) in by {
                asked.does(&format!("CREATE INDEX ON item USING ivfflat (v {class}) INCLUDE (a)"));
            }
            for (id, (v, a, b)) in rows.iter().enumerate() {
                asked.changes(&format!("INSERT INTO item VALUES ({id}, {a}, {b}, {v})"));
            }
            asked
        };
        let [plain, indexed] = [&[], &BY[..]].map(made);
        for (to, by, most, a, b) in asks {
            let (operator, _) = BY[by];
            let a = a.map(|a| format!("a = {a}"));
            let b = b.map(|b| format!("b <> {b}"));
            let whose: Vec<_> = a.into_iter().chain(b).collect();
            let whose = if whose.is_empty() {
                String::new()
            } else {
                format!("WHERE {}", whose.join(" AND "))
            };
            let query = format!(
                "SELECT id FROM item {whose} ORDER BY v {operator} {to}::vector, id LIMIT {most}"
            );
            prop_assert_eq!(told(&indexed, &query), told(&plain, &query), "{}", query);
        }
    }
}

#[test]
fn gql_asks_for_the_same() {
    let asked = items(&BY);
    let given = BTreeMap::from([("to".to_owned(), Value::Vector("[1,1]".parse().unwrap()))]);
    let text = "MATCH (i:item) RETURN i.id ORDER BY l2_distance(i.v, $to), i.id LIMIT 2";
    let before = asked.held().best();
    let whole = asked.held().gql(text, &given).unwrap();
    assert_eq!(listed(whole.rows()).join(" ; "), "1 ; 3");
    assert!(asked.held().best() > before);
    let explained = asked.explained_as(&Text::gql(text), &given);
    assert!(
        explained.contains("Order By: (item.v <-> $to)"),
        "{explained}"
    );
}
