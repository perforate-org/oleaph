//! JSON documents that give rows, and rows that are made documents.

use std::collections::BTreeMap;

use leaph_gql::spelling;

use crate::graph::asked::Asked;

const ITEM: &str = "CREATE TABLE item (no INTEGER PRIMARY KEY, name TEXT, price NUMERIC(10, 2), \
                    made DATE, tags TEXT[], doc JSONB)";

const ITEMS: &str = r#"INSERT INTO item VALUES
    (1, 'pen', 1.5, '2026-01-02', '{a,b}',
        '{"size": 3, "parts": [{"n": "cap", "w": 2}, {"n": "ink", "w": 5}]}'),
    (2, 'cup', NULL, NULL, NULL, '{"parts": []}'),
    (3, NULL, 7, '2026-03-04', '{c}', NULL)"#;

/// Queries, and what `PostgreSQL` 16 answers to each, which writes the zeros at the end of a
/// price too.
const ANSWERS: &[(&str, &str)] = &[
    (
        "SELECT i.no, p.value->>'n' FROM item i, jsonb_array_elements(i.doc->'parts') p ORDER BY 1, 2",
        "1 | cap ; 1 | ink",
    ),
    (
        "SELECT i.no, p->>'n' FROM item i LEFT JOIN LATERAL jsonb_array_elements(i.doc->'parts') p ON true ORDER BY 1, 2",
        "1 | cap ; 1 | ink ; 2 | NULL ; 3 | NULL",
    ),
    (
        "SELECT no, jsonb_array_elements(doc->'parts')->'w' FROM item ORDER BY 1, 2",
        "1 | 2 ; 1 | 5",
    ),
    (
        r#"SELECT * FROM jsonb_array_elements_text('["a", 1, null, [2]]')"#,
        "a ; 1 ; NULL ; [2]",
    ),
    (
        "SELECT * FROM jsonb_array_elements('[1, 2]') WITH ORDINALITY AS e (x, n)",
        "1 | 1 ; 2 | 2",
    ),
    (
        "SELECT no, k FROM item, jsonb_object_keys(doc) k ORDER BY 1, 2",
        "1 | parts ; 1 | size ; 2 | parts",
    ),
    (
        "SELECT e.key, e.value FROM item i, jsonb_each(i.doc) e WHERE i.no = 1 ORDER BY 1",
        r#"parts | [{"n": "cap", "w": 2}, {"n": "ink", "w": 5}] ; size | 3"#,
    ),
    (
        r#"SELECT k, v FROM jsonb_each_text('{"a": "x", "b": null, "c": {"d": 1}}') t (k, v)"#,
        r#"a | x ; b | NULL ; c | {"d": 1}"#,
    ),
    (
        "SELECT i.no, r.n, r.w FROM item i, jsonb_to_recordset(i.doc->'parts') AS r (n text, w int) WHERE r.w > 2",
        "1 | ink | 5",
    ),
    (
        r#"SELECT * FROM jsonb_to_recordset('[{"a": 1, "b": true}, {"a": "2"}, {}]') AS x (a int, b text)"#,
        "1 | true ; 2 | NULL ; NULL | NULL",
    ),
    (
        r#"SELECT * FROM jsonb_to_record('{"a": [1, 2], "b": "{x,y}", "c": ["p", null, 3], "f": true}') AS x (a int[], b text[], c text[], f boolean)"#,
        "{1,2} | {x,y} | {p,NULL,3} | t",
    ),
    (
        r#"SELECT * FROM jsonb_to_record('{"d": "2020-01-02", "n": "1.25", "j": {"k": [1]}, "u": 3, "D": 4}') AS x (d date, n numeric(5, 1), j jsonb, u smallint, "D" bigint, z text)"#,
        r#"2020-01-02 | 1.3 | {"k": [1]} | 3 | 4 | NULL"#,
    ),
    (
        r#"SELECT j IS NULL FROM jsonb_to_record('{"j": null}') AS (j jsonb)"#,
        "t",
    ),
    (
        "SELECT sum((p->>'w')::int) FROM item, jsonb_array_elements(doc->'parts') p",
        "7",
    ),
    (
        "SELECT no FROM item WHERE EXISTS (SELECT 1 FROM jsonb_array_elements(doc->'parts') p WHERE p->>'n' = 'ink')",
        "1",
    ),
    (
        "SELECT to_jsonb(i) FROM item i WHERE no = 1",
        r#"{"no": 1, "doc": {"size": 3, "parts": [{"n": "cap", "w": 2}, {"n": "ink", "w": 5}]}, "made": "2026-01-02", "name": "pen", "tags": ["a", "b"], "price": 1.5}"#,
    ),
    (
        "SELECT to_jsonb(item.*) FROM item WHERE no = 3",
        r#"{"no": 3, "doc": null, "made": "2026-03-04", "name": null, "tags": ["c"], "price": 7}"#,
    ),
    ("SELECT count(i), count(DISTINCT i) FROM item i", "3 | 3"),
    (
        "SELECT a.no, to_jsonb(b)->'name', to_jsonb(b) IS NULL FROM item a LEFT JOIN item b ON b.no = a.no + 1 ORDER BY 1",
        r#"1 | "cup" | f ; 2 | null | f ; 3 | NULL | t"#,
    ),
    (
        "SELECT count(b), count(*), count(DISTINCT b) FROM item a LEFT JOIN item b ON b.no = a.no + 1",
        "2 | 3 | 2",
    ),
    (
        r#"SELECT to_jsonb(q) FROM (SELECT no, name AS "Name" FROM item) q ORDER BY 1"#,
        r#"{"no": 1, "Name": "pen"} ; {"no": 2, "Name": "cup"} ; {"no": 3, "Name": null}"#,
    ),
    (
        "SELECT i.no, to_jsonb(x) FROM item i LEFT JOIN LATERAL (SELECT i.name AS of WHERE i.no < 3) x ON true ORDER BY 1",
        r#"1 | {"of": "pen"} ; 2 | {"of": "cup"} ; 3 | NULL"#,
    ),
    (
        "SELECT i.no, to_jsonb(x) FROM item i LEFT JOIN LATERAL (SELECT i.name AS of WHERE i.no > 2) x ON true ORDER BY 1",
        r#"1 | NULL ; 2 | NULL ; 3 | {"of": null}"#,
    ),
    (
        "SELECT jsonb_agg(q ORDER BY q.no) FROM (SELECT no, name FROM item) q",
        r#"[{"no": 1, "name": "pen"}, {"no": 2, "name": "cup"}, {"no": 3, "name": null}]"#,
    ),
    (
        "SELECT (SELECT jsonb_agg(p) FROM (SELECT b.no FROM item b WHERE b.no < a.no ORDER BY b.no) p) FROM item a ORDER BY a.no",
        r#"NULL ; [{"no": 1}] ; [{"no": 1}, {"no": 2}]"#,
    ),
    (
        "SELECT jsonb_build_object('item', i.*)->'item'->'tags' FROM item i ORDER BY no",
        r#"["a", "b"] ; null ; ["c"]"#,
    ),
    (
        r#"SELECT to_jsonb(e) FROM jsonb_each('{"a": 1}') e"#,
        r#"{"key": "a", "value": 1}"#,
    ),
    (
        "SELECT to_jsonb(n), to_jsonb(n.*) FROM generate_series(1, 2) n",
        "1 | 1 ; 2 | 2",
    ),
    (
        "SELECT to_jsonb(e.*) FROM jsonb_array_elements('[[1]]') e",
        "[1]",
    ),
    (
        r#"SELECT to_jsonb(x) FROM jsonb_to_record('{"a": 1}') x (a int, b text)"#,
        r#"{"a": 1, "b": null}"#,
    ),
    (
        "SELECT to_jsonb(v) FROM (VALUES (1, 'a')) v (x, y)",
        r#"{"x": 1, "y": "a"}"#,
    ),
    (
        "SELECT to_jsonb(t) FROM jsonb_array_elements('[1]') WITH ORDINALITY t",
        r#"{"value": 1, "ordinality": 1}"#,
    ),
];

#[test]
fn documents_and_rows_are_what_postgresql_makes_of_them() {
    let mut asked = Asked::default();
    asked.does(ITEM);
    asked.changes(ITEMS);
    let mut wrong = Vec::new();
    for (text, wanted) in ANSWERS {
        let rows = asked.sql(text);
        let rows = rows.iter().map(|row| {
            let row = row.iter().map(spelling::write);
            let row = row.map(|value| value.unwrap_or_else(|| "NULL".to_owned()));
            row.collect::<Vec<_>>().join(" | ")
        });
        let found = rows.collect::<Vec<_>>().join(" ; ");
        if found != *wanted {
            wrong.push(format!("{text}\n  wanted {wanted}\n  found  {found}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_document_of_another_form_gives_no_rows() {
    let mut asked = Asked::default();
    asked.does(ITEM);
    for from in [
        "jsonb_array_elements('{}')",
        "jsonb_array_elements_text('1')",
        "jsonb_object_keys('[1]')",
        "jsonb_each('[1]')",
        "jsonb_to_recordset('{}') AS (a INTEGER)",
        "jsonb_to_recordset('[1]') AS (a INTEGER)",
        "jsonb_to_recordset('[{\"a\": \"x\"}]') AS (a INTEGER)",
        "jsonb_to_record('[]') AS (a INTEGER)",
        "jsonb_to_record('{\"a\": 1.5}') AS (a INTEGER)",
        // An array of arrays is no array of integers or texts here.
        "jsonb_to_record('{\"a\": [[1]]}') AS (a INTEGER[])",
        "jsonb_to_record('{\"a\": [[1]]}') AS (a TEXT[])",
    ] {
        let text = format!("SELECT * FROM {from}");
        let rows = asked.held().sql(&text, &BTreeMap::new());
        assert!(rows.is_err(), "{text}: {rows:?}");
    }
    let nothing = asked.sql("SELECT * FROM jsonb_array_elements(NULL::jsonb)");
    assert!(nothing.is_empty(), "{nothing:?}");
}
