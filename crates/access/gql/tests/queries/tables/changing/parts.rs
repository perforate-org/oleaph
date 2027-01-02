//! What `PostgreSQL` does with a part of an array or of a document that is given a value.

use crate::graph::asked::{Asked, listed};

/// Changes, and the rows that `PostgreSQL` 18 returns for each, in the order of their text.
const ANSWERS: &[(&str, &str)] = &[
    (
        "UPDATE note SET doc['a']['b'][0] = '9' WHERE id = 1 RETURNING doc",
        "{\"a\": {\"b\": [9, 2]}, \"k\": 1, \"n\": null}",
    ),
    (
        "UPDATE note SET doc['a']['b'][-1] = '9' WHERE id = 1 RETURNING doc",
        "{\"a\": {\"b\": [1, 9]}, \"k\": 1, \"n\": null}",
    ),
    (
        "UPDATE note SET doc['a']['b'][4] = '9' WHERE id = 1 RETURNING doc",
        "{\"a\": {\"b\": [1, 2, null, null, 9]}, \"k\": 1, \"n\": null}",
    ),
    (
        "UPDATE note SET doc['a']['b']['1'] = '9' WHERE id = 1 RETURNING doc",
        "{\"a\": {\"b\": [1, 9]}, \"k\": 1, \"n\": null}",
    ),
    (
        "UPDATE note SET doc['z']['b'][2] = '9' WHERE id = 1 RETURNING doc",
        "{\"a\": {\"b\": [1, 2]}, \"k\": 1, \"n\": null, \"z\": {\"b\": [null, null, 9]}}",
    ),
    (
        "UPDATE note SET doc['a'] = NULL WHERE id = 1 RETURNING doc",
        "{\"a\": null, \"k\": 1, \"n\": null}",
    ),
    (
        "UPDATE note SET doc['k'] = to_jsonb(tags[1] + 4) WHERE id = 1 RETURNING doc",
        "{\"a\": {\"b\": [1, 2]}, \"k\": 5, \"n\": null}",
    ),
    (
        "UPDATE note SET doc['p'] = '1', doc['q'] = '\"x\"', id = 5 WHERE id = 1 RETURNING id, doc",
        "5 | {\"a\": {\"b\": [1, 2]}, \"k\": 1, \"n\": null, \"p\": 1, \"q\": \"x\"}",
    ),
    (
        "UPDATE note SET doc['p'] = '1', doc['q'] = doc['k'] WHERE id = 1 RETURNING doc",
        "{\"a\": {\"b\": [1, 2]}, \"k\": 1, \"n\": null, \"p\": 1, \"q\": 1}",
    ),
    (
        "UPDATE note SET doc['a'] = '1' WHERE id = 2 RETURNING doc",
        "{\"a\": 1}",
    ),
    (
        "UPDATE note SET doc[1] = '1' WHERE id = 2 RETURNING doc",
        "[null, 1]",
    ),
    (
        "UPDATE note SET doc['a'][1] = '1' WHERE id = 2 RETURNING doc",
        "{\"a\": [null, 1]}",
    ),
    (
        "UPDATE note SET doc[words[1]] = to_jsonb(words) WHERE id = 1 RETURNING doc",
        "{\"a\": {\"b\": [1, 2]}, \"k\": 1, \"n\": null, \"x\": [\"x\", \"y\"]}",
    ),
    (
        "UPDATE note SET tags[1] = 5 WHERE id = 1 RETURNING tags",
        "{5,2}",
    ),
    (
        "UPDATE note SET tags[1] = '5' WHERE id = 1 RETURNING tags",
        "{5,2}",
    ),
    (
        "UPDATE note SET tags[2] = NULL WHERE id = 1 RETURNING tags",
        "{1,NULL}",
    ),
    (
        "UPDATE note SET tags[4] = 7 WHERE id = 1 RETURNING tags",
        "{1,2,NULL,7}",
    ),
    (
        "UPDATE note SET tags[1] = 1.6 WHERE id = 1 RETURNING tags",
        "{2,2}",
    ),
    (
        "UPDATE note SET tags[1] = id::bigint + 1 WHERE id = 1 RETURNING tags",
        "{2,2}",
    ),
    (
        "UPDATE note SET tags[1] = tags[2], tags[2] = tags[1] WHERE id = 1 RETURNING tags",
        "{2,1}",
    ),
    (
        "UPDATE note SET tags[1:2] = '{8,9}' WHERE id = 1 RETURNING tags",
        "{8,9}",
    ),
    (
        "UPDATE note SET tags[2:3] = ARRAY[8, 9, 10] WHERE id = 1 RETURNING tags",
        "{1,8,9}",
    ),
    (
        "UPDATE note SET tags[:1] = ARRAY[8] WHERE id = 1 RETURNING tags",
        "{8,2}",
    ),
    (
        "UPDATE note SET tags[:] = ARRAY[8, 9] WHERE id = 1 RETURNING tags",
        "{8,9}",
    ),
    (
        "UPDATE note SET tags[1:2] = NULL WHERE id = 1 RETURNING tags",
        "{1,2}",
    ),
    (
        "UPDATE note SET tags[1] = 5 WHERE id = 2 RETURNING tags",
        "{5}",
    ),
    (
        "UPDATE note SET tags[1:2] = ARRAY[1, 2] WHERE id = 2 RETURNING tags",
        "{1,2}",
    ),
    (
        "UPDATE note SET words[1] = 5 WHERE id = 1 RETURNING words",
        "{5,y}",
    ),
    (
        "UPDATE note SET words[1] = 'q' RETURNING id, words",
        "1 | {q,y} ; 2 | {q}",
    ),
    (
        "UPDATE note SET words[2] = upper(words[2]) WHERE id = 1 RETURNING words, old.words",
        "{x,Y} | {x,y}",
    ),
    (
        "INSERT INTO note (id, tags) VALUES (1, '{7}') ON CONFLICT (id) DO UPDATE SET tags[2] = excluded.tags[1] RETURNING tags",
        "{1,7}",
    ),
    (
        "INSERT INTO note (id, doc) VALUES (1, '{\"v\": 3}') ON CONFLICT (id) DO UPDATE SET doc['v'] = excluded.doc['v'] RETURNING doc",
        "{\"a\": {\"b\": [1, 2]}, \"k\": 1, \"n\": null, \"v\": 3}",
    ),
    (
        "MERGE INTO note USING (VALUES (1, 6)) v(i, x) ON note.id = v.i WHEN MATCHED THEN UPDATE SET tags[2] = x, doc['x'] = to_jsonb(x) RETURNING tags, doc",
        "{1,6} | {\"a\": {\"b\": [1, 2]}, \"k\": 1, \"n\": null, \"x\": 6}",
    ),
    (
        "UPDATE note SET doc[0] = '9' WHERE id = 1 RETURNING doc",
        "{\"0\": 9, \"a\": {\"b\": [1, 2]}, \"k\": 1, \"n\": null}",
    ),
    (
        "INSERT INTO note (id, doc) VALUES (1, '{\"v\": 3}'), (7, '{\"v\": 4}') ON CONFLICT (id) DO UPDATE SET doc['v'] = excluded.doc['v'] RETURNING id, doc",
        "1 | {\"a\": {\"b\": [1, 2]}, \"k\": 1, \"n\": null, \"v\": 3} ; 7 | {\"v\": 4}",
    ),
    (
        "INSERT INTO note (id, tags) VALUES ('1', '{7,8}') ON CONFLICT (id) DO UPDATE SET tags = note.tags || excluded.tags, words[1] = excluded.id + 1 RETURNING tags, words",
        "{1,2,7,8} | {2,y}",
    ),
    (
        "UPDATE note SET words[1] = tags[1], words[2] = 1.25 WHERE id = 1 RETURNING words",
        "{1,1.25}",
    ),
];

/// Changes that are refused, as they are by `PostgreSQL` 18.
const REFUSED: &[(&str, &str)] = &[
    (
        "UPDATE note SET doc['n']['b'] = '9' WHERE id = 1 RETURNING doc",
        "invalid operand",
    ),
    (
        "UPDATE note SET doc['a']['b'][-3] = '9' WHERE id = 1 RETURNING doc",
        "invalid operand",
    ),
    (
        "UPDATE note SET doc['a']['b']['x'] = '9' WHERE id = 1 RETURNING doc",
        "invalid operand",
    ),
    (
        "UPDATE note SET doc['k']['b'] = '9' WHERE id = 1 RETURNING doc",
        "invalid operand",
    ),
    (
        "UPDATE note SET doc[NULL] = '1' WHERE id = 1 RETURNING doc",
        "invalid operand",
    ),
    (
        "UPDATE note SET doc['k'] = 5 WHERE id = 1 RETURNING doc",
        "is not supported yet",
    ),
    (
        "UPDATE note SET doc['k'] = 'x' WHERE id = 1 RETURNING doc",
        "invalid input syntax for type json",
    ),
    (
        "UPDATE note SET tags[NULL] = 7 WHERE id = 1 RETURNING tags",
        "array subscript in assignment must not be null",
    ),
    (
        "UPDATE note SET tags[2:4] = ARRAY[8] WHERE id = 1 RETURNING tags",
        "source array too small",
    ),
    (
        "UPDATE note SET tags[2000000000] = 1 WHERE id = 1 RETURNING tags",
        "value out of range",
    ),
    (
        "UPDATE note SET tags[1] = 'z' WHERE id = 1 RETURNING tags",
        "invalid input syntax for type integer: \"z\"",
    ),
    (
        "UPDATE note SET tags[1] = 1, tags = NULL WHERE id = 1 RETURNING tags",
        "multiple assignments to same column",
    ),
];

/// Notes with arrays and documents.
fn tables() -> Asked {
    let mut asked = Asked::default();
    asked.does(
        "CREATE TABLE note (id INTEGER PRIMARY KEY, tags INTEGER[], words TEXT[], doc JSONB)",
    );
    asked.changes(
        r#"INSERT INTO note VALUES
         (1, '{1,2}', '{x,y}', '{"a":{"b":[1,2]},"n":null,"k":1}'), (2, NULL, '{}', NULL)"#,
    );
    asked
}

#[test]
fn a_part_is_given_a_value() {
    for (text, wanted) in ANSWERS {
        let mut rows = listed(&tables().returned(text));
        rows.sort();
        assert_eq!(rows.join(" ; "), *wanted, "{text}");
    }
}

#[test]
fn a_part_that_can_not_be_is_refused() {
    for (text, why) in REFUSED {
        tables().change_fails(text, why);
    }
}
