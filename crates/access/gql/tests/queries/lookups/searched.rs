//! What a text has that is searched, which an index of its words tells.

use proptest::collection::vec;
use proptest::prelude::*;

use crate::graph::asked::{Asked, listed};

/// The indexes of one of two tables that are alike otherwise.
const INDEXES: [&[&str]; 3] = [
    &["(found)"],
    &["(to_tsvector('english', says))"],
    &[
        "(found, tags) WHERE id >= 0",
        "(to_tsvector('simple', says))",
    ],
];

/// Two tables of the same rows, of which each `says` something, one of which has `indexes`.
fn tables(says: &[String], indexes: &[&str]) -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE fast (id INT PRIMARY KEY, says TEXT, found TSVECTOR, tags INT[])");
    asked.does("CREATE TABLE slow (id INT, says TEXT, found TSVECTOR, tags INT[])");
    for of in indexes {
        asked.does(&format!("CREATE INDEX ON fast USING gin {of}"));
    }
    let rows = says.iter().enumerate();
    let rows = rows.map(|(id, text)| {
        format!("({id}, '{text}', setweight(to_tsvector('english', '{text}'), 'B'), '{{{id}}}')")
    });
    let rows: Vec<_> = rows.collect();
    for table in ["fast", "slow"] {
        asked.changes(&format!("INSERT INTO {table} VALUES {}", rows.join(", ")));
        asked.changes(&format!("INSERT INTO {table} (id) VALUES (100)"));
    }
    asked
}

fn text() -> impl Strategy<Value = String> {
    let word = prop::sample::select(vec!["cat", "cats", "cart", "car", "dog", "the", "Über"]);
    vec(word, 0..5).prop_map(|words| words.join(" "))
}

fn query() -> impl Strategy<Value = String> {
    let word = prop::sample::select(vec![
        "cat", "cats", "ca:*", "c:*", "car:B", "car:*B", "dog", "dog:A", "über", "a:*",
    ]);
    let leaf = word.prop_map(ToOwned::to_owned);
    leaf.prop_recursive(3, 8, 2, |inner| {
        let operator = prop::sample::select(vec!["&", "|", "<->", "<2>"]);
        prop_oneof![
            4 => (inner.clone(), operator, inner.clone())
                .prop_map(|(left, operator, right)| format!("({left} {operator} {right})")),
            1 => inner.prop_map(|of| format!("!{of}")),
        ]
    })
}

fn conditions() -> impl Strategy<Value = String> {
    (0..5, query()).prop_map(|(of, query)| match of {
        0 => format!("found @@ '{query}'"),
        1 => format!("to_tsquery('english', '{query}') @@ found"),
        2 => format!("to_tsvector('english', says) @@ '{query}'::tsquery"),
        3 => format!("to_tsvector('simple', says) @@ '{query}' OR found @@ '{query}'"),
        _ => format!("found @@ '{query}' AND tags && '{{0,2,4}}'"),
    })
}

proptest! {
    #![proptest_config(ProptestConfig { max_shrink_time: 10_000, ..ProptestConfig::default() })]
    #[test]
    fn an_index_of_words_changes_no_answer(
        says in vec(text(), 1..10),
        others in vec(text(), 0..4),
        indexes in prop::sample::select(INDEXES.to_vec()),
        conditions in vec(conditions(), 4),
    ) {
        let mut asked = tables(&says, indexes);
        for (id, text) in others.iter().enumerate() {
            // Some of these are there.
            for table in ["fast", "slow"] {
                let set = format!("says = '{text}', found = '{text}'::tsvector");
                asked.changes(&format!("UPDATE {table} SET {set} WHERE id = {id}"));
            }
        }
        prop_assert!(asked.held().is_indexed_right());
        for condition in conditions {
            let of = |table| {
                let text = format!("SELECT id FROM {table} WHERE {condition} ORDER BY id");
                listed(&asked.sql(&text))
            };
            prop_assert_eq!(of("fast"), of("slow"), "{}", &condition);
        }
    }
}

#[test]
fn an_index_of_words_is_looked_into_for_them() {
    let mut asked = Asked::default();
    asked.does(
        "CREATE TABLE post (id INT PRIMARY KEY, says TEXT, found TSVECTOR \
         GENERATED ALWAYS AS (setweight(to_tsvector('english', says), 'A')) STORED)",
    );
    asked.does("CREATE INDEX ON post USING gin (found)");
    asked.does("CREATE INDEX ON post USING gin (to_tsvector('simple', says))");
    asked.changes(
        "INSERT INTO post (id, says) SELECT n, 'Everyone word' || n % 100 || ' says' \
         FROM generate_series(1, 1000) AS s (n)",
    );
    let held = asked.held();
    for (condition, found, looks, scans) in [
        ("found @@ 'word7'", 10, 1, 0),
        ("found @@ to_tsquery('english', 'word7 & saying')", 10, 2, 0),
        ("found @@ 'word7 | word8'", 20, 2, 0),
        // What begins so is one stretch, whatever it is.
        ("found @@ 'word7:*'", 110, 1, 0),
        ("found @@ 'word1:* & word17:*'", 10, 2, 0),
        ("found @@ 'word1:* | word17:*'", 110, 1, 0),
        ("found @@ 'word7 & !word8'", 10, 1, 0),
        ("found @@ 'word7 <-> say'", 10, 2, 0),
        ("found @@ 'word7:A'", 10, 1, 0),
        ("found @@ 'word7:B'", 0, 1, 0),
        ("found @@ 'none'", 0, 1, 0),
        ("found @@ ''::tsquery", 0, 0, 0),
        ("found @@ NULL::tsquery", 0, 0, 0),
        // It is known by the few that one of them may have.
        ("found @@ 'word7 | everyon & word8'", 20, 2, 0),
        ("to_tsvector('simple', says) @@ 'says & word7'", 10, 2, 0),
        // Nothing tells of these.
        ("found @@ '!word7'", 990, 0, 1),
        ("to_tsvector('english', says) @@ 'word7'", 10, 0, 1),
    ] {
        let before = [held.looks(), held.scans()];
        let rows = asked.sql(&format!(
            "SELECT id FROM post WHERE {condition} ORDER BY id"
        ));
        let told = [held.looks() - before[0], held.scans() - before[1]];
        // It is asked in one place, and then where the rows are.
        assert_eq!(
            (rows.len(), told),
            (found, [looks * 2, scans * 2]),
            "{condition}"
        );
    }
}

#[test]
fn long_words_and_edges_are_found() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE person (id INT PRIMARY KEY)");
    asked.does("CREATE EDGE TABLE wrote (FROM person TO person, found TSVECTOR)");
    asked.does("CREATE INDEX ON wrote USING gin (found)");
    asked.changes("INSERT INTO person VALUES (1), (2), (3)");
    asked.changes(
        "INSERT INTO wrote (src, dst, found) VALUES (1, 2, 'cat:1 sat:2'), (2, 3, 'cart car'), \
         (3, 1, repeat('x', 300)::tsvector), (3, 2, (repeat('x', 300) || 'y')::tsvector)",
    );
    let scans = asked.held().scans();
    asked.agrees(&[
        ("SELECT src FROM wrote WHERE found @@ 'ca:* & sat'", "1"),
        ("SELECT src FROM wrote WHERE found @@ 'car:* & c:*'", "2"),
        (
            "SELECT dst FROM wrote WHERE found @@ repeat('x', 300)::tsquery",
            "1",
        ),
        (
            "SELECT dst FROM wrote WHERE found @@ (repeat('x', 299) || ':*')::tsquery ORDER BY 1",
            "1 ; 2",
        ),
        (
            "SELECT dst FROM wrote WHERE found @@ (repeat('x', 301) || ':*')::tsquery",
            "",
        ),
    ]);
    assert_eq!(asked.held().scans(), scans);
}
