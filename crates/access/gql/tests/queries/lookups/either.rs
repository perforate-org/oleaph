//! What has one of several values, which an index is looked into for at once.

use std::collections::BTreeMap;

use leaph_gql::Value;
use proptest::collection::vec;
use proptest::prelude::*;

use crate::graph::asked::{Asked, listed};

/// The rows of a table, each with some `a` and `b`.
type Rows = Vec<(Option<i64>, Option<i64>)>;

/// Two tables of the same `rows`, one of which has indexes.
fn tables(rows: &Rows) -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE fast (id INT PRIMARY KEY, a INT, b INT, c TEXT)");
    asked.does("CREATE TABLE slow (id INT, a INT, b INT, c TEXT)");
    asked.does("CREATE INDEX ab ON fast (a, b)");
    asked.does("CREATE INDEX ba ON fast (b DESC)");
    asked.does("CREATE UNIQUE INDEX ci ON fast (c, id)");
    let told = |value: &Option<i64>| value.map_or_else(|| "NULL".to_owned(), |it| it.to_string());
    let rows = rows.iter().enumerate().map(|(id, (a, b))| {
        let c = id % 3;
        format!("({id}, {}, {}, 'c{c}')", told(a), told(b))
    });
    let rows: Vec<_> = rows.collect();
    for table in ["fast", "slow"] {
        asked.changes(&format!("INSERT INTO {table} VALUES {}", rows.join(", ")));
    }
    asked
}

/// What a row may be asked to be.
fn conditions() -> impl Strategy<Value = String> {
    let one = prop_oneof![Just("a"), Just("b"), Just("id")];
    let value =
        prop_oneof![4 => (0..5_i64).prop_map(|it| it.to_string()), 1 => Just("NULL".to_owned())];
    let values = vec(value.clone(), 1..4).prop_map(|all| all.join(", "));
    let leaf = prop_oneof![
        (one.clone(), values.clone()).prop_map(|(of, all)| format!("{of} IN ({all})")),
        (one.clone(), values).prop_map(|(of, all)| format!("{of} = ANY ('{{{all}}}'::int[])")),
        (one, prop::sample::select(vec!["=", "<", ">="]), value)
            .prop_map(|(of, op, it)| format!("{of} {op} {it}")),
        prop::sample::select(vec!["c IN ('c1', 'c2')", "c = 'c0'"]).prop_map(ToOwned::to_owned),
    ];
    leaf.prop_recursive(3, 8, 2, |inner| {
        let word = prop::sample::select(vec!["AND", "OR"]);
        (inner.clone(), word, inner)
            .prop_map(|(left, word, right)| format!("({left} {word} {right})"))
    })
}

proptest! {
    #![proptest_config(ProptestConfig { max_shrink_time: 10_000, ..ProptestConfig::default() })]
    #[test]
    fn an_index_that_is_looked_into_for_several_changes_no_answer(
        rows in vec((prop::option::of(0..5_i64), prop::option::of(0..5_i64)), 1..12),
        conditions in vec(conditions(), 4),
    ) {
        let asked = tables(&rows);
        for condition in conditions {
            let of = |table| {
                let text = format!("SELECT id, a, b FROM {table} WHERE {condition} ORDER BY id");
                listed(&asked.sql(&text))
            };
            prop_assert_eq!(of("fast"), of("slow"), "{}", &condition);
        }
    }
}

#[test]
fn several_values_are_looked_for_at_once() {
    let rows = (0..40).map(|id| (Some(id % 8), Some(id % 5))).collect();
    let asked = tables(&rows);
    let held = asked.held();
    for (condition, found, looks) in [
        ("id IN (3, 9, 30)", 3, 3),
        // One that is asked for twice is one, and a NULL is none.
        ("id IN (3, 3, NULL, 9)", 2, 2),
        ("id IN (NULL)", 0, 0),
        ("id = ANY ('{3,9}'::int[])", 2, 2),
        ("id = ANY (NULL::int[])", 0, 0),
        ("id = ANY ('{}'::int[])", 0, 0),
        ("id = 3 OR 9 = id OR id IN (20, 30)", 4, 4),
        // Each has its own.
        ("(a = 1 AND b = 1) OR (a = 3 AND b = 0)", 2, 2),
        ("a IN (1, 5) AND b IN (0, 2, 4)", 6, 6),
        ("a IN (1, 5) AND b > 3", 2, 2),
        ("(a = 1 OR a = 5) AND id > 3", 9, 2),
        // One stretch has all of these.
        ("a > 6 OR a > 5", 10, 1),
        // The one is less than some.
        ("id = 7 AND a IN (1, 7)", 1, 1),
    ] {
        let (before, scans) = (held.looks(), held.scans());
        let rows = asked.sql(&format!(
            "SELECT id FROM fast WHERE {condition} ORDER BY id"
        ));
        let told = (rows.len(), held.looks() - before, held.scans() - scans);
        // It is asked in one place, and then where the rows are.
        assert_eq!(told, (found, looks * 2, 0), "{condition}");
    }
    for condition in ["id = 3 OR c = 'c2' OR b IS NULL", "id = 1 OR a + 1 = 2"] {
        let scans = held.scans();
        let _rows = asked.sql(&format!(
            "SELECT id FROM fast WHERE {condition} ORDER BY id"
        ));
        assert_eq!(held.scans() - scans, 2, "{condition}");
    }
    let given = BTreeMap::from([(
        "1".to_owned(),
        Value::List([5, 6].map(Value::Int32).to_vec()),
    )]);
    let explained = asked.explained_for("SELECT id FROM fast WHERE id = ANY ($1)", &given);
    assert!(
        explained.contains("Index Cond: (id = ANY ($1))"),
        "{explained}"
    );
}
