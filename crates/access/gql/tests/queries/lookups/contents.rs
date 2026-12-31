//! What has something in its arrays and documents, which an index of these tells.

use proptest::collection::vec;
use proptest::prelude::*;

use crate::graph::asked::{Asked, listed};

/// The rows of a table: an array and a document each.
type Rows = Vec<[String; 2]>;

/// The indexes of one of two tables that are alike otherwise.
const INDEXES: [&[&str]; 3] = [
    &["(tags)", "(doc)"],
    &["(tags, doc jsonb_path_ops) WHERE id >= 0"],
    &[
        "((doc -> 'a'))",
        "(doc jsonb_path_ops)",
        "(tags) WHERE id > 3",
    ],
];

/// Two tables of the same `rows`, one of which has `indexes`.
fn tables(rows: &Rows, indexes: &[&str]) -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE fast (id INT PRIMARY KEY, tags INT[], doc JSONB)");
    asked.does("CREATE TABLE slow (id INT, tags INT[], doc JSONB)");
    for of in indexes {
        asked.does(&format!("CREATE INDEX ON fast USING gin {of}"));
    }
    let rows = rows.iter().enumerate();
    let rows = rows.map(|(id, [tags, doc])| format!("({id}, {tags}, {doc})"));
    let rows: Vec<_> = rows.collect();
    for table in ["fast", "slow"] {
        asked.changes(&format!("INSERT INTO {table} VALUES {}", rows.join(", ")));
    }
    asked
}

fn array() -> impl Strategy<Value = String> {
    let entry =
        prop_oneof![5 => (0..4_i64).prop_map(|it| it.to_string()), 1 => Just("NULL".into())];
    let whole = vec(entry, 0..4).prop_map(|all| format!("'{{{}}}'::int[]", all.join(",")));
    prop_oneof![9 => whole, 1 => Just("NULL::int[]".to_owned())]
}

fn json() -> impl Strategy<Value = String> {
    let leaf = prop::sample::select(vec![
        "1", "1.0", "10e-1", "2.50", "2.5", "-0.0", "0", "true", "null", "\"a\"", "\"b\"", "\"1\"",
        "[]", "{}",
    ]);
    let leaf = leaf.prop_map(ToOwned::to_owned);
    leaf.prop_recursive(3, 8, 3, |inner| {
        let field = (prop::sample::select(vec!["a", "b", "c"]), inner.clone());
        let field = field.prop_map(|(key, value)| format!("\"{key}\": {value}"));
        prop_oneof![
            vec(inner, 0..3).prop_map(|all| format!("[{}]", all.join(", "))),
            vec(field, 0..3).prop_map(|all| format!("{{{}}}", all.join(", "))),
        ]
    })
}

fn document() -> impl Strategy<Value = String> {
    let whole = json().prop_map(|whole| format!("'{whole}'::jsonb"));
    prop_oneof![9 => whole, 1 => Just("NULL::jsonb".to_owned())]
}

/// What a row may be asked to be.
fn conditions() -> impl Strategy<Value = String> {
    let key = prop::sample::select(vec!["'a'", "'b'", "'c'", "'1'"]);
    let keys = vec(key.clone(), 0..3).prop_map(|all| format!("ARRAY[{}]::text[]", all.join(", ")));
    let leaf = prop_oneof![
        array().prop_map(|with| format!("tags @> {with}")),
        array().prop_map(|with| format!("{with} && tags")),
        array().prop_map(|with| format!("{with} <@ tags")),
        array().prop_map(|with| format!("tags <@ {with}")),
        (0..4).prop_map(|with| format!("{with} = ANY (tags)")),
        document().prop_map(|with| format!("doc @> {with}")),
        document().prop_map(|with| format!("{with} <@ doc")),
        document().prop_map(|with| format!("doc -> 'a' @> {with}")),
        key.prop_map(|key| format!("doc ? {key}")),
        keys.clone().prop_map(|keys| format!("doc ?| {keys}")),
        keys.prop_map(|keys| format!("doc ?& {keys}")),
        Just("id IN (1, 5)".to_owned()),
    ];
    leaf.prop_recursive(2, 6, 2, |inner| {
        let word = prop::sample::select(vec!["AND", "OR"]);
        (inner.clone(), word, inner)
            .prop_map(|(left, word, right)| format!("({left} {word} {right})"))
    })
}

fn rows() -> impl Strategy<Value = Rows> {
    vec((array(), document()).prop_map(<[_; 2]>::from), 1..10)
}

proptest! {
    #![proptest_config(ProptestConfig { max_shrink_time: 10_000, ..ProptestConfig::default() })]
    #[test]
    fn an_index_of_contents_changes_no_answer(
        rows in rows(),
        others in rows(),
        indexes in prop::sample::select(INDEXES.to_vec()),
        conditions in vec(conditions(), 4),
    ) {
        let mut asked = tables(&rows, indexes);
        for (id, [tags, doc]) in others.iter().enumerate().skip(1) {
            // Some of these are there.
            for table in ["fast", "slow"] {
                let set = if id % 2 == 0 { format!("doc = {doc}") } else { format!("tags = {tags}") };
                asked.changes(&format!("UPDATE {table} SET {set} WHERE id = {id}"));
            }
        }
        for table in ["fast", "slow"] {
            asked.changes(&format!("DELETE FROM {table} WHERE id = 0"));
        }
        for condition in conditions {
            let of = |table| {
                let text = format!("SELECT id FROM {table} WHERE {condition} ORDER BY id");
                listed(&asked.sql(&text))
            };
            prop_assert_eq!(of("fast"), of("slow"), "{}", &condition);
        }
    }
}

/// A thousand rows, of which few have most of the numbers and all have a common one.
fn thousand(index: &str) -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE fast (id INT PRIMARY KEY, tags INT[], doc JSONB)");
    asked.does(&format!("CREATE INDEX i ON fast USING gin {index}"));
    asked.changes(
        "INSERT INTO fast SELECT n, ARRAY[0, n % 2 + 1, n % 100 + 10], \
         jsonb_build_object('all', 'x', 'n', n % 100, 'in', jsonb_build_array(n, 'y')) \
         FROM generate_series(1, 1000) AS s (n)",
    );
    asked
}

#[test]
fn an_index_of_contents_is_looked_into_for_them() {
    let asked = thousand("(tags, doc)");
    let held = asked.held();
    for (condition, found, looks, scans) in [
        ("tags @> ARRAY[17]", 10, 1, 0),
        ("17 = ANY (tags)", 10, 1, 0),
        ("tags && ARRAY[17, 18, 18, NULL]", 20, 2, 0),
        ("tags && '{}'::int[]", 0, 0, 0),
        ("tags @> ARRAY[17, NULL]", 0, 0, 0),
        ("tags @> NULL::int[]", 0, 0, 0),
        // The one is told whole at once.
        ("tags @> ARRAY[0, 17]", 10, 2, 0),
        ("doc @> '{\"n\": 7}'", 10, 1, 0),
        ("doc @> '{\"n\": 7, \"all\": \"x\"}'", 10, 2, 0),
        ("doc @> '{\"in\": [7]}'", 1, 1, 0),
        (
            "doc @> '{\"in\": [7, \"y\"]}' AND tags @> ARRAY[0]",
            1,
            3,
            0,
        ),
        ("doc ? 'none'", 0, 1, 0),
        ("doc ?| ARRAY['none', 'other']", 0, 2, 0),
        ("doc ?& ARRAY['none', 'n']", 0, 2, 0),
        (
            "tags @> ARRAY[17] OR doc @> '{\"n\": 7, \"all\": \"x\"}'",
            10,
            3,
            0,
        ),
        // Neither is told whole at first.
        ("tags @> ARRAY[0, 1]", 500, 4, 0),
        // What is in all is no help, and nothing tells of the rest.
        ("tags @> '{}'::int[] AND id > 0", 1000, 0, 1),
        ("tags <@ ARRAY[0, 1, 17]", 0, 0, 1),
    ] {
        let before = [held.looks(), held.scans()];
        let rows = asked.sql(&format!(
            "SELECT id FROM fast WHERE {condition} ORDER BY id"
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
fn an_index_of_values_alone_tells_of_no_keys() {
    let asked = thousand("(doc jsonb_path_ops)");
    let held = asked.held();
    for (condition, found, looks) in [("doc @> '{\"n\": 7}'", 10, 1), ("doc ? 'n'", 1000, 0)] {
        let before = held.looks();
        let rows = asked.sql(&format!(
            "SELECT id FROM fast WHERE {condition} ORDER BY id"
        ));
        assert_eq!(
            (rows.len(), held.looks() - before),
            (found, looks * 2),
            "{condition}"
        );
    }
}

#[test]
fn what_a_transaction_wrote_is_found_in_it() {
    let mut asked = thousand("(tags, doc)");
    let ids = "SELECT id FROM fast WHERE tags @> ARRAY[17, 2] AND doc ? 'new' ORDER BY id";
    let told = asked.told_together(&[
        "UPDATE fast SET doc = doc || '{\"new\": 1}' WHERE id IN (7, 107, 207)",
        "UPDATE fast SET tags = array_remove(tags, 2) WHERE id = 107",
        "INSERT INTO fast VALUES (2000, '{2,17}', '{\"new\": 2}'), (2001, '{2}', '{\"new\": 2}')",
        "DELETE FROM fast WHERE id = 7",
        ids,
        "UPDATE fast SET doc = NULL WHERE id = 207",
        ids,
    ]);
    let told: Vec<_> = told.iter().map(|rows| listed(rows)).collect();
    assert_eq!(told, [vec!["207", "2000"], vec!["2000"]]);
    assert_eq!(listed(&asked.sql(ids)), ["2000"]);
    asked.not_together(&["DELETE FROM fast", "SELECT 1 / 0"], "zero");
    assert_eq!(listed(&asked.sql(ids)), ["2000"]);
}

#[test]
fn edges_are_found_by_what_they_have() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE person (id INT PRIMARY KEY, likes TEXT[])");
    asked.does("CREATE EDGE TABLE knows (FROM person TO person, of TEXT[], more JSONB)");
    asked.changes("INSERT INTO person VALUES (1, '{a,b}'), (2, '{b,c}'), (3, NULL)");
    asked.changes(
        "INSERT INTO knows (src, dst, of, more) VALUES (1, 2, '{work}', '{\"at\": [1, 2]}'), \
         (2, 3, '{work,home}', '{\"at\": 2}'), (3, 1, NULL, '{}')",
    );
    // It is made of those that there are.
    asked.does("CREATE INDEX ON knows USING gin (of, more)");
    asked.does("CREATE INDEX ON person USING gin (likes)");
    assert!(asked.held().is_indexed_right());
    let looks = asked.held().looks();
    asked.agrees(&[
        (
            "SELECT src FROM knows WHERE of @> '{work}' ORDER BY src",
            "1 ; 2",
        ),
        ("SELECT src FROM knows WHERE 'home' = ANY (of)", "2"),
        ("SELECT src FROM knows WHERE more @> '{\"at\": [2]}'", "1"),
        ("SELECT src FROM knows WHERE more @> '{\"at\": 2}'", "2"),
    ]);
    assert!(asked.held().looks() >= looks + 8);
    let scans = asked.held().scans();
    let found = asked.sql(
        "SELECT a.id, k.dst FROM person a JOIN knows k ON k.src = a.id \
         WHERE 'b' = ANY (a.likes) ORDER BY a.id",
    );
    assert_eq!(listed(&found), ["1 | 2", "2 | 3"]);
    assert_eq!(asked.held().scans(), scans);
    asked.changes("DELETE FROM knows WHERE more @> '{\"at\": 2}'");
    asked.agrees(&[(
        "SELECT src FROM knows WHERE of && '{home,work}' ORDER BY 1",
        "1",
    )]);
}

#[test]
fn an_index_of_contents_goes_with_its_columns() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE t (id INT, n INT, says TEXT, tags INT[], doc JSONB, all_of JSONB[])");
    for (of, why) in [
        ("(n)", "an index of the contents of a column of this type"),
        (
            "(says)",
            "an index of the contents of a column of this type",
        ),
        (
            "(all_of)",
            "an index of the contents of a column of this type",
        ),
        (
            "(tags jsonb_path_ops)",
            "jsonb_path_ops for a column of no documents",
        ),
        (
            "(doc, (doc -> 'a') jsonb_path_ops)",
            "jsonb_path_ops for some of the columns alone",
        ),
        ("(nobody)", "nobody"),
        ("(doc, doc)", "goes twice by the same"),
    ] {
        asked.sql_fails(&format!("CREATE INDEX ON t USING gin {of}"), why);
    }
    asked.sql_fails(
        "CREATE INDEX ON t (tags, doc)",
        "an index of a column of this type",
    );
    let indexes = |of: &Asked| of.held().catalog().each_index().count();
    asked.does("CREATE INDEX ON t USING gin (tags, doc jsonb_path_ops)");
    asked.changes("INSERT INTO t (id, tags, doc) VALUES (1, '{1}', '{}'), (2, '{2}', '[3]')");
    assert_eq!(
        listed(&asked.sql("SELECT id FROM t WHERE tags @> '{2}'")),
        ["2"]
    );
    asked.sql_fails("ALTER TABLE t ALTER COLUMN tags TYPE TEXT", "");
    assert_eq!(indexes(&asked), 1);
    asked.does("ALTER TABLE t DROP COLUMN doc");
    assert_eq!(indexes(&asked), 0);
}
