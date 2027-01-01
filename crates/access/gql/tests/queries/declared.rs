//! Tables that are declared of a graph held in memory: whoever writes keeps
//! to them, in either language, and what was there before is made to.
//! That two rows do not have the same is for the shards to see to, once an
//! index is there.

mod altered;
mod columns;
mod comments;
mod conditions;
mod enums;
mod explained;
mod gone;
mod keys;
mod nearest;
mod references;
mod sequences;
mod together;
mod views;
mod words;

use std::collections::{BTreeMap, BTreeSet};

use oleaph_gql::{Answer, Edit, Parsed, ResultColumn, Text, Value};

use crate::graph::asked::Asked;

fn text(text: &str) -> Value {
    Value::Text(text.to_owned())
}

const PERSON: &str = "CREATE TABLE person (no INTEGER PRIMARY KEY, name TEXT NOT NULL, \
         age SMALLINT DEFAULT 18)";

#[test]
fn an_edit_in_sql_tells_how_many_rows_it_changed_if_asked_to_count() {
    let mut asked = Asked::default();
    asked.does(PERSON);
    let insert = "INSERT INTO person (no, name) VALUES (1, 'Ann')";
    for (text, tells) in [(Text::sql(insert), false), (Text::counted(insert), true)] {
        let parsed = Parsed::of(&text).unwrap();
        let edit = Edit::new(&parsed, asked.held().catalog(), &BTreeMap::new()).unwrap();
        assert_eq!(edit.tells(), tells);
    }
}

//= docs/tables.md#what-a-table-checks
//# A value that does not fit, a missing value in a `NOT NULL` column, or an
//# edge between the wrong tables fails the statement, and nothing changes.
#[test]
fn whoever_writes_keeps_to_a_table_in_either_language() {
    let mut asked = Asked::default();
    asked.does(PERSON);
    asked.changes("INSERT INTO person (no, name) VALUES (1, 'Ann')");
    asked.writes("INSERT (:person {no: 2, name: 'Bob', age: 30})");
    let rows = asked.sql("SELECT no, name, age FROM person ORDER BY no");
    assert_eq!(
        rows,
        [
            [Value::Int32(1), text("Ann"), Value::Int16(18)],
            [Value::Int32(2), text("Bob"), Value::Int16(30)]
        ]
    );
    for (query, why) in [
        (
            "INSERT (:person {no: 3})",
            "name of the table person may not be null",
        ),
        (
            "INSERT (:person {no: 'x', name: 'Cy'})",
            "a value for no of the table person",
        ),
        (
            "INSERT (:person {no: 3, name: 'Cy', age: 70000})",
            "a value for age",
        ),
        (
            "MATCH (p:person {no: 1}) SET p.name = NULL",
            "may not be null",
        ),
        ("MATCH (p:person {no: 1}) REMOVE p.name", "may not be null"),
        ("INSERT (n:other) SET n:person", "may not be null"),
    ] {
        asked.gql_fails(query, why);
    }
    let count = asked.gql("MATCH (n) RETURN count(*)");
    assert_eq!(count, [[Value::Int64(2)]], "none of these changed anything");
    // What only counts when a query is over may be made up for in it.
    asked.writes("INSERT (n:other {no: 4}) SET n:person SET n.name = 'Dee'");
    let dee = asked.gql("MATCH (p:person {name: 'Dee'}) RETURN p.no, p.age");
    assert_eq!(dee, [[Value::Int32(4), Value::Int16(18)]]);
}

//= docs/tables.md#what-a-table-checks
//# If one cannot be, the declaration is undone and no value changes.
#[test]
fn what_was_there_is_made_to_keep_to_a_table_or_there_is_none() {
    let mut asked = Asked::default();
    asked.writes("INSERT (:person {no: 1, name: 'Ann'}), (:person {no: 2}), (:other {no: 2})");
    asked.sql_fails(PERSON, "name of the table person may not be null");
    // Nothing is declared, so anything goes.
    asked.writes("INSERT (:person {no: 'x', name: 'X'})");
    asked.writes("MATCH (p:person) WHERE p.name IS NULL SET p.name = 'Bob'");
    asked.sql_fails(PERSON, "a value for no of the table person");
    asked.writes("MATCH (p:person {name: 'X'}) SET p.no = 2");
    asked.sql_fails(PERSON, "only one may");
    asked.writes("MATCH (p:person {name: 'X'}) SET p.no = 3");
    asked.does(PERSON);
    let rows = asked.sql("SELECT no, name, age FROM person ORDER BY no");
    let row = |id, name| vec![Value::Int32(id), text(name), Value::Int16(18)];
    assert_eq!(rows, [row(1, "Ann"), row(2, "Bob"), row(3, "X")]);
    asked.sql_fails(PERSON, "there is a table called person");
    asked.does("CREATE TABLE IF NOT EXISTS person (no INTEGER PRIMARY KEY)");
}

//= docs/tables.md#what-a-table-checks
//# `DROP COLUMN` removes the declaration, and the values stay as properties.
#[test]
fn a_table_gets_and_loses_columns() {
    let mut asked = Asked::default();
    asked.does(PERSON);
    asked.changes("INSERT INTO person (no, name) VALUES (1, 'Ann'), (2, 'Bob')");
    asked.sql_fails(
        "ALTER TABLE person ADD COLUMN mail TEXT NOT NULL",
        "mail of the table person may not be null",
    );
    asked.changes("INSERT INTO person (no, name) VALUES (3, 'Cy')");
    asked.does("ALTER TABLE person ADD COLUMN level BIGINT NOT NULL DEFAULT 1");
    asked.changes("INSERT INTO person (no, name) VALUES (4, 'Dee')");
    let levels = asked.sql("SELECT level FROM person");
    assert_eq!(levels, vec![vec![Value::Int64(1)]; 4]);
    asked.sql_fails(
        "ALTER TABLE person ADD COLUMN level TEXT",
        "has a column called level",
    );
    asked.does("ALTER TABLE person DROP COLUMN no");
    asked.changes("INSERT INTO person (name) VALUES ('Eve')");
    // What the rows had is theirs still, and nothing keeps it apart.
    asked.writes("INSERT (:person {no: 4, name: 'Dee'})");
    let ids = asked.gql("MATCH (p:person {no: 4}) RETURN p.name");
    assert_eq!(ids, [[text("Dee")], [text("Dee")]]);
    asked.sql_fails("ALTER TABLE person DROP COLUMN no", "no column called no");
    asked.does("ALTER TABLE person DROP COLUMN IF EXISTS no");
}

//= docs/tables.md#what-a-table-checks
//# `DROP TABLE` takes a table away with all of its rows at one moment, however
//# many there are.
#[test]
fn a_table_goes_with_its_rows() {
    let mut asked = Asked::default();
    asked.does(PERSON);
    asked.changes("INSERT INTO person (no, name) VALUES (1, 'Ann'), (2, 'Bob')");
    asked.writes("INSERT (:other {no: 1})");
    asked.does("DROP TABLE person");
    let left = asked.gql("MATCH (n) RETURN n.no, n.name");
    assert_eq!(
        left,
        [[Value::Int64(1), Value::Null]],
        "what is of no table stays"
    );
    asked.sql_fails("DROP TABLE person", "no table called person");
    asked.does("DROP TABLE IF EXISTS person");
    asked.writes("INSERT (:person {no: 1}), (:person {no: 1})");
}

//= docs/tables.md#what-a-table-checks
//# A value that does not fit, a missing value in a `NOT NULL` column, or an
//# edge between the wrong tables fails the statement, and nothing changes.
//= docs/tables.md#keys-and-references
//# A node at the end of an edge cannot be deleted, unless the edge table says
//# `ON DELETE CASCADE`.
#[test]
fn edges_go_between_the_rows_they_are_declared_to() {
    let mut asked = Asked::default();
    asked.does(PERSON);
    asked.does("CREATE TABLE city (no INTEGER PRIMARY KEY)");
    asked.writes(
        "INSERT (a:person {no: 1, name: 'Ann'}), (b:person {no: 2, name: 'Bob'}), \
         (c:city {no: 1}), (a)-[:lives]->(c), (a)-[:knows]->(b)",
    );
    asked.does("CREATE EDGE TABLE lives (FROM person TO city, since INTEGER DEFAULT 2000)");
    asked.does("CREATE EDGE TABLE knows (FROM person TO person) ON DELETE CASCADE");
    let since = asked.gql("MATCH ()-[l:lives]->() RETURN l.since");
    assert_eq!(since, [[Value::Int32(2000)]], "an edge that had nothing");
    let between = "may not go between these nodes";
    for query in [
        "MATCH (a:person {no: 1}), (b:person {no: 2}) INSERT (a)-[:lives]->(b)",
        "MATCH (c:city) INSERT (c)-[:knows]->(c)",
        "MATCH (a:person {no: 1}) REMOVE a:person",
        "MATCH (c:city) REMOVE c:city",
    ] {
        asked.gql_fails(query, between);
    }
    asked.gql_fails("MATCH (c:city) DELETE c", "DETACH");
    asked.sql_fails("DROP TABLE city", "lives go between rows");
    // The edges that are to go with an end go with it.
    asked.writes("MATCH (b:person {no: 2}) DELETE b");
    assert_eq!(asked.sql("SELECT count(*) FROM knows"), [[Value::Int64(0)]]);
    asked.writes(
        "MATCH (a:person {no: 1}) \
         INSERT (a)-[:knows]->(b:person {no: 3, name: 'Cy'}), (b)-[:knows]->(b)",
    );
    asked.writes("MATCH (b:person {no: 3}) REMOVE b:person");
    assert_eq!(asked.sql("SELECT count(*) FROM knows"), [[Value::Int64(0)]]);
    asked.writes("MATCH ()-[l:lives]->() DELETE l");
    for table in ["lives", "city", "knows"] {
        asked.writes(&format!("MATCH (n:{table}) DELETE n"));
        asked.does(&format!("DROP TABLE {table}"));
    }
}

#[test]
fn an_edit_looks_at_the_ends_of_the_edges_that_it_has_to() {
    let mut asked = Asked::default();
    asked.does(PERSON);
    asked.does("CREATE EDGE TABLE knows (FROM person TO person, since INTEGER)");
    asked.writes(
        "INSERT (a:person {no: 1, name: 'Ann'})-[:knows]->(b:person {no: 2, name: 'Bob'}), \
         (a)-[:likes {much: 1}]->(:thing)",
    );
    for (text, fetched) in [
        // An edge that is there goes between its ends already.
        ("MATCH ()-[e:knows]->() SET e.since = 5", 9),
        // Of a node that leaves a table, only edges of tables are held to.
        ("MATCH (t:thing) SET t:person, t.no = 3, t.name = 'It'", 2),
        ("MATCH (t:thing) REMOVE t:person", 4),
    ] {
        let before = asked.held().fetched();
        let _done = asked.held_mut().edit(text, &BTreeMap::new()).unwrap();
        assert_eq!(asked.held().fetched() - before, fetched, "{text}");
    }
}

#[test]
fn a_node_that_comes_into_a_table_has_its_defaults_for_what_it_lacks() {
    let mut asked = Asked::default();
    asked.does(PERSON);
    asked.does("CREATE TABLE guest (age SMALLINT DEFAULT 30)");
    let row = "n.no = 1, n.name = 'Ann'";
    for (had, set, age) in [
        ("", format!("n:person, {row}"), Value::Int16(18)),
        ("{age: 5}", format!("n:person, {row}"), Value::Int16(5)),
        ("", format!("n:person, {row}, n.age = 7"), Value::Int16(7)),
        ("", format!("n:person, {row}, n.age = NULL"), Value::Null),
        // Nothing stays of what it had.
        (
            "{age: 5}",
            "n:person, n = {no: 1, name: 'Ann'}".to_owned(),
            Value::Int16(18),
        ),
        (
            "{age: 5}",
            "n:person, n = {no: 1, name: 'Ann', age: 7}".to_owned(),
            Value::Int16(7),
        ),
        // The first of two tables says it.
        ("", format!("n:person, n:guest, {row}"), Value::Int16(18)),
        // What another node is given says nothing.
        (
            "{age: 5}",
            format!("n:person, {row}, m = {{age: 8}}"),
            Value::Int16(5),
        ),
        ("", format!("n:person, {row}, m.age = 9"), Value::Int16(18)),
    ] {
        asked.writes(&format!("INSERT (:new {had}), (:other)"));
        asked.writes(&format!("MATCH (n:new), (m:other) SET {set}"));
        let found = asked.gql("MATCH (n:new) RETURN n.age");
        assert_eq!(found, [[age]], "{had} {set}");
        asked.writes("MATCH (n) DELETE n");
    }
}

//= docs/tables.md#ids
//# It cannot be changed, and no column can be named `_id`.
#[test]
fn a_table_has_a_column_called_id_beside_what_the_database_calls_a_row() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT)");
    asked.does("CREATE EDGE TABLE follows (FROM person TO person)");
    asked.changes("INSERT INTO person (id, name) VALUES (1, 'Ann'), (2, 'Bob')");
    asked.changes("INSERT INTO follows (src, dst) VALUES (1, 2)");
    let rows = asked.sql("SELECT * FROM person ORDER BY id");
    assert_eq!(
        rows,
        [
            [Value::Int32(1), text("Ann")],
            [Value::Int32(2), text("Bob")]
        ]
    );
    let ends = asked.sql("SELECT src, dst FROM follows");
    assert_eq!(ends, [[Value::Int32(1), Value::Int32(2)]]);
    let followed = "SELECT q.name FROM person p JOIN follows f ON p.id = f.src \
         JOIN person q ON q.id = f.dst WHERE p.id = 1";
    assert_eq!(asked.sql(followed), [[text("Bob")]]);
    // In GQL it is a property, and `ELEMENT_ID` is what SQL calls `_id`.
    let system = asked.sql("SELECT _id FROM person WHERE id = 2");
    let element = asked.gql("MATCH (p:person {id: 2}) RETURN ELEMENT_ID(p)");
    assert_eq!(system, element);
    assert_ne!(system, [[Value::Int32(2)]]);
    let to = asked.sql("SELECT _dst FROM follows");
    assert_eq!(to, element);
    for query in [
        "CREATE TABLE other (_id INTEGER)",
        "ALTER TABLE follows ADD COLUMN _src INTEGER",
    ] {
        asked.sql_fails(query, "cannot be");
    }
}

//= docs/tables.md#what-a-table-checks
//# End the declaration with `STRICT` to refuse them.
#[test]
fn a_strict_table_has_nothing_but_its_columns() {
    let mut asked = Asked::default();
    asked.writes("INSERT (:item {no: 1, colour: 'red'})");
    let strict = "CREATE TABLE item (no INTEGER) STRICT";
    asked.sql_fails(strict, "item has no column colour");
    asked.writes("MATCH (i:item) REMOVE i.colour");
    asked.does(strict);
    asked.gql_fails(
        "MATCH (i:item) SET i.colour = 'red'",
        "item has no column colour",
    );
    // Unless another table of the same vertex has it.
    asked.does("CREATE TABLE painted (colour TEXT)");
    asked.writes("MATCH (i:item) SET i:painted, i.colour = 'red'");
    assert_eq!(asked.sql("SELECT colour FROM painted"), [[text("red")]]);
}

#[test]
fn a_label_with_defaults_is_not_set_along_with_a_map_that_is_computed() {
    let mut asked = Asked::default();
    asked.does(PERSON);
    asked.writes("INSERT (:one {no: 1, name: 'Ann'}), (:other {no: 2, name: 'Bob'})");
    let both = "CYPHER MATCH (n:one), (m:other) SET n:person, ";
    asked.gql_fails(
        &format!("{both}n += properties(m)"),
        "columns that have a default, and of a map",
    );
    asked.writes(&format!("{both}m += properties(n)"));
    let rows = "MATCH (n) RETURN n.no, n.name, n.age ORDER BY n.age";
    let ann = |age| vec![Value::Int32(1), text("Ann"), age];
    let rows = asked.gql(rows);
    assert!(rows.contains(&ann(Value::Int16(18))), "{rows:?}");
    assert_eq!(rows.len(), 2);
    // No column of this one has a default.
    asked.writes("CYPHER MATCH (n:one), (m:other) SET m:plain, m += properties(n)");
    assert_eq!(asked.gql("MATCH (n:plain) RETURN n.name"), [[text("Ann")]]);
}

#[test]
fn a_function_cannot_be_created_or_dropped_yet() {
    let mut asked = Asked::default();
    for text in [
        "CREATE FUNCTION one() RETURNS integer LANGUAGE sql AS 'SELECT 1'",
        "DROP FUNCTION one()",
    ] {
        asked.sql_fails(text, "a function of your own");
    }
}

/// The one whole number in each row that `text` in GQL comes to.
fn numbers(asked: &Asked, text: &str) -> Vec<i64> {
    let rows = asked.gql(text);
    let numbers = rows.iter().map(|row| match row.as_slice() {
        [Value::Int32(number)] => i64::from(*number),
        other => panic!("{text}: {other:?}"),
    });
    numbers.collect()
}

/// This graph counts anew with each query, so that what one gives out twice
/// shows.
#[test]
fn each_row_that_a_query_makes_has_a_number_of_its_own() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no SERIAL, name TEXT, also SERIAL)");
    asked.does("CREATE EDGE TABLE near (FROM item TO item, no SERIAL)");
    let all = "MATCH (i:item) RETURN i.no ORDER BY i.no";
    for query in [
        "INSERT (:item {name: 'a'}), (:item {name: 'b'}), (:item {name: 'c'})",
        "FOR name IN ['a', 'b', 'c'] INSERT (:item {name: name})",
        "INSERT (a:item)-[:near]->(b:item)-[:near]->(c:item)",
        "INSERT (:new), (:new), (:new) NEXT MATCH (n:new) SET n:item",
        "FOR name IN ['a', 'b', 'c'] MERGE (:item {name: name})",
        "INSERT (:item {no: 1}), (:item {no: 2}), (:item {no: 3})",
        "INSERT (:new {no: 1}), (:new {no: 2}), (:new {no: 3}) NEXT MATCH (n:new) SET n:item",
    ] {
        asked.writes(query);
        assert_eq!(numbers(&asked, all), [1, 2, 3], "{query}");
        let both = numbers(&asked, "MATCH (i:item) RETURN i.also ORDER BY i.also");
        assert_eq!(both, [1, 2, 3], "{query}");
        let edges = "MATCH ()-[e:near]->() RETURN e.no ORDER BY e.no";
        let edges = numbers(&asked, edges);
        assert!(edges.is_empty() || edges == [1, 2], "{edges:?}");
        asked.writes("MATCH (n) DETACH DELETE n");
    }
    let merged = "MERGE (n:new) ON CREATE SET n:item";
    asked.gql_fails(merged, "a MERGE that puts something into a table");
}

#[test]
fn the_rows_of_a_query_are_numbered_as_it_orders_them() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no SERIAL, name TEXT, size INTEGER)");
    asked.changes(
        "INSERT INTO item (name, size) SELECT v.name, v.size \
         FROM (VALUES ('c', 3), ('a', 1), ('b', 2)) AS v (name, size) ORDER BY v.size",
    );
    let all = "MATCH (i:item) RETURN i.no ORDER BY i.size";
    assert_eq!(numbers(&asked, all), [1, 2, 3]);
    asked.changes("INSERT INTO item (no, size) SELECT size + 10, size + 3 FROM item");
    assert_eq!(numbers(&asked, all), [1, 2, 3, 11, 12, 13]);
    let few = "SELECT t.name FROM (SELECT name, size FROM item ORDER BY size DESC LIMIT 4) AS t \
               WHERE t.size < 4";
    assert_eq!(asked.sql(few), [[text("c")]]);
}

//= docs/tables.md#numbers-and-uuids
//# A `GENERATED ALWAYS` column takes a value only from `COPY` and from `INSERT
//# … OVERRIDING SYSTEM VALUE`
#[test]
fn a_column_that_numbers_for_good_takes_no_other_number() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no INTEGER GENERATED ALWAYS AS IDENTITY, name TEXT)");
    asked.writes("INSERT (:item {name: 'a'}), (:other)");
    for query in [
        "INSERT (:item {no: 5})",
        "MERGE (:item {no: 5})",
        "MATCH (o:other) SET o:item, o.no = 5",
    ] {
        asked.gql_fails(query, "the column no takes no value but its own");
    }
    let changed = "MATCH (i:item) SET i.no = 5";
    asked.gql_fails(
        changed,
        "no of the table item is the number of a row for good",
    );
    asked.gql_fails("MATCH (i:item) REMOVE i.no", "may not be null");
    asked.writes("MATCH (i:item) SET i.no = 1, i.name = 'b'");
    assert_eq!(numbers(&asked, "MATCH (i:item) RETURN i.no"), [1]);
}

//= docs/tables.md#numbers-and-uuids
//# A `GENERATED ALWAYS` column takes a value only from `COPY` and from `INSERT
//# … OVERRIDING SYSTEM VALUE`
#[test]
fn a_row_may_say_that_it_keeps_its_number_or_has_another() {
    let mut asked = Asked::default();
    asked.does(
        "CREATE TABLE item (no INTEGER GENERATED ALWAYS AS IDENTITY, name TEXT, \
         code INTEGER GENERATED BY DEFAULT AS IDENTITY, at SERIAL)",
    );
    let refused = "INSERT INTO item (no, name) VALUES (70, 'a')";
    asked.change_fails(refused, "the column no takes no value but its own");
    asked.changes(
        "INSERT INTO item (no, name, code, at) OVERRIDING SYSTEM VALUE VALUES (70, 'a', 80, 90)",
    );
    asked.changes(
        "INSERT INTO item (no, name, code, at) OVERRIDING USER VALUE VALUES (71, 'b', 81, 91)",
    );
    let all = "SELECT no, code, at FROM item ORDER BY name";
    let number = Value::from;
    assert_eq!(
        asked.sql(all),
        [[70, 80, 90].map(number), [1, 1, 91].map(number)]
    );
}

#[test]
fn what_is_there_is_numbered_as_a_column_comes() {
    let mut asked = Asked::default();
    asked.writes("INSERT (:item), (:item {no: 7}), (:item), (:other)");
    asked.does("CREATE TABLE item (no SERIAL)");
    let all = "MATCH (i:item) RETURN i.no ORDER BY i.no";
    assert_eq!(numbers(&asked, all), [1, 2, 7]);
    let other = asked.gql("MATCH (o:other) RETURN o.no");
    assert_eq!(other, [[Value::Null]]);
}

#[test]
fn a_uuid_is_kept_as_one_or_as_the_text_that_shows_it() {
    let mut asked = Asked::default();
    let shown = "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11";
    let given = Value::Uuid(shown.parse().unwrap());
    asked.writes("INSERT (:item {no: 0}), (:other)");
    asked.does(
        "CREATE TABLE item (no INTEGER, id UUID DEFAULT gen_random_uuid(), \
         also UUID DEFAULT uuidv7(), name TEXT DEFAULT uuidv4())",
    );
    asked.writes("INSERT (:item {no: 1})");
    asked.changes(&format!(
        "INSERT INTO item (no, id, also, name) VALUES (2, '{shown}', NULL, uuid '{shown}')"
    ));
    let mut all = asked.sql("SELECT id, also, name FROM item ORDER BY no");
    let as_given = [given.clone(), Value::Null, text(shown)];
    assert_eq!(all.pop().unwrap(), as_given);
    let anew: BTreeSet<_> = all.iter().flatten().map(ToString::to_string).collect();
    assert_eq!(anew.len(), 6, "{all:?}");
    for row in &all {
        assert!(matches!(
            row[..],
            [Value::Uuid(_), Value::Uuid(_), Value::Text(_)]
        ));
    }
    for found in [
        format!("SELECT id FROM item WHERE id = '{}'", shown.to_uppercase()),
        format!(
            "SELECT id FROM item WHERE no = 2 AND id > '{}'",
            shown.replace("a0", "90")
        ),
    ] {
        assert_eq!(asked.sql(&found), [[given.clone()]], "{found}");
    }
    let found = format!("MATCH (i:item {{id: CAST('{shown}' AS UUID)}}) RETURN i.id");
    assert_eq!(asked.gql(&found), [[given]]);
    asked.gql_fails("MATCH (i:item) SET i.id = 'a0eebc99'", "id");
    let merged = "MERGE (n:new) ON CREATE SET n:item";
    asked.gql_fails(merged, "a MERGE that puts something into a table");
    for (kind, why) in [("VARCHAR(35)", "too long"), ("INTEGER", "of another type")] {
        let refused = format!("CREATE TABLE short (id {kind} DEFAULT gen_random_uuid())");
        asked.sql_fails(&refused, why);
    }
}

/// Two rows, of which the second lacks what may be lacking.
fn with_two() -> Asked {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no INTEGER PRIMARY KEY, name TEXT, size INTEGER, at SERIAL)");
    asked.changes("INSERT INTO item (no, name, size) VALUES (1, 'a', 10), (2, 'b', NULL)");
    asked
}

/// The number, the name and the size of each item, as text.
fn items(rows: &[Vec<Value>]) -> String {
    let word = |value: &Value| {
        if let Value::Int32(number) = value {
            number.to_string()
        } else if let Value::Text(text) = value {
            text.clone()
        } else {
            assert_eq!(*value, Value::Null, "no other is in an item");
            "-".to_owned()
        }
    };
    let row = |row: &Vec<Value>| row.iter().map(word).collect::<Vec<_>>().join(" ");
    rows.iter().map(row).collect::<Vec<_>>().join("; ")
}

#[test]
fn a_row_that_conflicts_is_dropped_or_changes_the_one_that_is_there() {
    let all = "SELECT no, name, size FROM item ORDER BY no";
    for (query, returned, after) in [
        (
            "INSERT INTO item (no, name) VALUES (1, 'x'), (3, 'c'), (3, 'd') \
             ON CONFLICT DO NOTHING RETURNING no, name",
            "3 c",
            "1 a 10; 2 b -; 3 c -",
        ),
        (
            "INSERT INTO item (no, name) VALUES (2, 'x') ON CONFLICT (no) DO NOTHING RETURNING no",
            "",
            "1 a 10; 2 b -",
        ),
        (
            "INSERT INTO item (no, name, size) VALUES (1, 'x', 5), (3, 'c', 7) \
             ON CONFLICT (no) DO UPDATE SET name = excluded.name, size = item.size + excluded.size \
             RETURNING no, name, size",
            "1 x 15; 3 c 7",
            "1 x 15; 2 b -; 3 c 7",
        ),
        (
            "INSERT INTO item (no, name) VALUES (1, 'x'), (2, 'y') ON CONFLICT (no) \
             DO UPDATE SET name = excluded.name WHERE item.size > 5 RETURNING no, name",
            "1 x",
            "1 x 10; 2 b -",
        ),
        // What the row does not say is what it would have had.
        (
            "INSERT INTO item (no, name) VALUES (1, 'x') ON CONFLICT (no) \
             DO UPDATE SET name = excluded.name, size = excluded.size RETURNING no, name",
            "1 x",
            "1 x -; 2 b -",
        ),
        (
            "INSERT INTO item (no, name) SELECT no + 1, name FROM item WHERE no < 3 \
             ON CONFLICT (no) DO UPDATE SET name = excluded.name RETURNING no, name",
            "2 a; 3 b",
            "1 a 10; 2 a -; 3 b -",
        ),
    ] {
        let mut asked = with_two();
        assert_eq!(items(&asked.returned(query)), returned, "{query}");
        assert_eq!(items(&asked.sql(all)), after, "{query}");
    }
}

#[test]
fn a_node_that_conflicts_is_met_by_what_is_unique_of_it() {
    let all = "SELECT no, name, size FROM item ORDER BY no";
    for (query, after) in [
        (
            "FOR no IN [1, 3, 3] INSERT (:item {no: no, name: 'x'}) ON CONFLICT DO NOTHING",
            "1 a 10; 2 b -; 3 x -",
        ),
        (
            "FOR no IN [2, 3] INSERT (i:item {no: no, name: 'x'}) \
             ON CONFLICT (no) DO UPDATE SET i.size = no",
            "1 a 10; 2 b 2; 3 x -",
        ),
        // Without a value for what is unique there is nothing to conflict.
        (
            "MATCH (i:item) INSERT (:other {no: 1}) ON CONFLICT DO NOTHING",
            "1 a 10; 2 b -",
        ),
    ] {
        let mut asked = with_two();
        asked.writes(query);
        assert_eq!(items(&asked.sql(all)), after, "{query}");
    }
    let others = "MATCH (o:other) RETURN o.no";
    let mut asked = with_two();
    asked.writes("FOR n IN [1, 1] INSERT (:other {no: n}) ON CONFLICT DO NOTHING");
    assert_eq!(asked.gql(others).len(), 2, "nothing of these is unique");
}

//= docs/tables.md#keys-and-references
//# Rows with a NULL among those columns may repeat.
#[test]
fn a_row_shares_no_key_of_several_and_a_null_with_none() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no INTEGER PRIMARY KEY, name TEXT UNIQUE)");
    asked.changes("INSERT INTO item (no, name) VALUES (1, 'a'), (2, 'b')");
    asked.writes(
        "FOR i IN [{no: 1, name: 'z'}, {no: 9, name: 'b'}, {no: 3, name: 'c'}, \
         {no: 4, name: 'c'}, {no: 4, name: 'd'}, {no: 5}, {no: 6}] \
         INSERT (:item {no: i.no, name: i.name}) ON CONFLICT DO NOTHING",
    );
    let all = "SELECT no, name FROM item ORDER BY no";
    assert_eq!(items(&asked.sql(all)), "1 a; 2 b; 3 c; 4 d; 5 -; 6 -");
    let named = "INSERT INTO item (no, name) VALUES (7, 'c') \
                 ON CONFLICT (name) DO UPDATE SET no = excluded.no";
    asked.changes(named);
    assert_eq!(items(&asked.sql(all)), "1 a; 2 b; 4 d; 5 -; 6 -; 7 c");
}

#[test]
fn no_row_is_changed_twice_by_what_conflicts() {
    let mut asked = with_two();
    let twice = "comes to one node twice";
    let update = "ON CONFLICT (no) DO UPDATE SET name = excluded.name";
    for rows in ["(1, 'x'), (1, 'y')", "(3, 'x'), (3, 'y')"] {
        let query = format!("INSERT INTO item (no, name) VALUES {rows} {update}");
        asked.change_fails(&query, twice);
    }
    // What the condition leaves out is not changed.
    asked.changes(&format!(
        "INSERT INTO item (no, name) VALUES (1, 'x'), (1, 'y') {update} WHERE excluded.name = 'y'"
    ));
    assert_eq!(
        items(&asked.sql("SELECT name FROM item ORDER BY no")),
        "y; b"
    );
    asked.change_fails(
        "INSERT INTO item (no, size) VALUES (1, 1) ON CONFLICT (size) DO NOTHING",
        "size",
    );
    let numbers = numbers(&asked, "MATCH (i:item) RETURN i.at ORDER BY i.at");
    assert_eq!(numbers, [1, 2], "a row that conflicts takes no number");
}

fn json(spelt: &str) -> Value {
    Value::Json(spelt.parse().unwrap())
}

#[test]
fn a_document_is_kept_and_asked_of_in_either_language() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE post (no INTEGER PRIMARY KEY, doc JSONB NOT NULL, tags JSON)");
    asked.changes(
        r#"INSERT INTO post VALUES
            (1, '{"title": "a", "by": {"name": "Ann"}, "n": 2}', '["x", "y"]'),
            (2, jsonb_build_object('title', 'b', 'n', 1.5), NULL)"#,
    );
    asked.writes("INSERT (:post {no: 3, doc: {title: 'c', n: 3}, tags: ['y']})");
    for (query, rows) in [
        (
            "SELECT doc ->> 'title', doc -> 'n' FROM post ORDER BY no",
            vec![
                vec![text("a"), json("2")],
                vec![text("b"), json("1.5")],
                vec![text("c"), json("3")],
            ],
        ),
        (
            "SELECT no FROM post WHERE doc @> '{\"by\": {\"name\": \"Ann\"}}'",
            vec![vec![Value::Int32(1)]],
        ),
        (
            "SELECT no FROM post WHERE tags ? 'y' AND (doc -> 'n')::int4 > 2",
            vec![vec![Value::Int32(3)]],
        ),
        (
            "SELECT no FROM post ORDER BY doc -> 'n' DESC",
            vec![
                vec![Value::Int32(3)],
                vec![Value::Int32(1)],
                vec![Value::Int32(2)],
            ],
        ),
        (
            "SELECT doc #>> '{by,name}', doc - 'by' FROM post WHERE no = 1",
            vec![vec![text("Ann"), json(r#"{"n": 2, "title": "a"}"#)]],
        ),
        (
            "SELECT jsonb_agg(tags -> 5), jsonb_object_agg(doc ->> 'title', no) FROM post",
            vec![vec![
                json("[null, null, null]"),
                json(r#"{"a": 1, "b": 2, "c": 3}"#),
            ]],
        ),
        (
            "SELECT jsonb_agg(no) FROM post WHERE no > 9",
            vec![vec![Value::Null]],
        ),
        (
            "SELECT count(*) FROM post GROUP BY tags -> 5 = tags -> 6",
            vec![vec![Value::Int64(3)]],
        ),
    ] {
        assert_eq!(asked.sql(query), rows, "{query}");
    }
    let rows = asked.gql(
        "MATCH (p:post) WHERE p.doc.by.name = 'Ann' OR p.doc.n = 3 \
         RETURN p.no, p.doc.title AS title, CAST(p.doc.n AS INT32) + 1 AS n ORDER BY p.no",
    );
    assert_eq!(
        rows,
        [
            [Value::Int32(1), json("\"a\""), Value::Int64(3)],
            [Value::Int32(3), json("\"c\""), Value::Int64(4)]
        ]
    );
    asked.changes("UPDATE post SET doc = jsonb_set(doc, '{by,name}', '\"Bo\"') || '{\"n\": 7}'");
    assert_eq!(
        asked.sql("SELECT doc FROM post WHERE no = 1"),
        [[json(r#"{"title": "a", "by": {"name": "Bo"}, "n": 7}"#)]]
    );
    asked.change_fails(
        "INSERT INTO post VALUES (4, '{')",
        "invalid input syntax for type json",
    );
}

//= docs/postgresql.md#types-and-functions
//# Such a column cannot be `UNIQUE`.
#[test]
fn an_index_has_no_place_for_a_document() {
    let mut asked = Asked::default();
    for (columns, why) in [
        ("doc JSONB PRIMARY KEY", "a key of this type"),
        ("no INTEGER, doc JSON UNIQUE", "a key of this type"),
        ("doc JSON[], UNIQUE (doc)", "a key of this type"),
    ] {
        asked.sql_fails(&format!("CREATE TABLE post ({columns})"), why);
    }
    asked.does("CREATE TABLE note (doc JSON)");
    asked.sql_fails("CREATE INDEX ON note (doc)", "a column of this type");
    asked.does("CREATE TABLE item (no INTEGER PRIMARY KEY, name TEXT)");
    asked.changes("INSERT INTO item VALUES (1, 'a'), (2, 'b')");
    for (condition, rows) in [
        ("no = CAST('1' AS JSON)", 1),
        ("no = CAST('[1]' AS JSON)", 0),
        ("no < CAST('2' AS JSON)", 1),
        ("name = CAST('\"b\"' AS JSON)", 1),
    ] {
        let found = asked.gql(&format!("MATCH (i:item) WHERE i.{condition} RETURN i.name"));
        assert_eq!(found.len(), rows, "{condition}");
    }
}

#[test]
fn an_array_that_is_given_has_as_many_dimensions_as_it_says_in_sql() {
    let asked = Asked::default();
    let one = |number| Value::List(vec![Value::Int64(number)]);
    let given = BTreeMap::from([("1".to_owned(), Value::List(vec![one(1), one(2)]))]);
    let [answer, apart] = asked.held().sql("SELECT $1::bigint[]", &given).unwrap();
    assert_eq!(answer.rows(), [given.values().cloned().collect::<Vec<_>>()]);
    assert_eq!(answer.rows(), apart.rows());
    let cast = "RETURN CAST($1 AS LIST<INT64>)";
    assert!(asked.held().gql(cast, &given).is_err());
}

/// How many digits after the point each column of `answer` shows.
fn scales(answer: &Answer) -> Vec<u8> {
    answer.columns().iter().map(ResultColumn::scale).collect()
}

#[test]
fn a_column_shows_the_digits_that_it_is_declared_with() {
    let mut asked = Asked::default();
    asked
        .does("CREATE TABLE item (name TEXT, price DECIMAL(10, 2), rate DECIMAL(5, 3), n INTEGER)");
    asked.changes("INSERT INTO item (name, price, rate, n) VALUES ('tea', 2.5, 0.1, 3)");
    let three = BTreeMap::from([("1".to_owned(), Value::Int64(3))]);
    for (text, wanted) in [
        ("SELECT price, name, n FROM item", vec![2, 0, 0]),
        ("SELECT price AS p, rate AS p FROM item", vec![2, 3]),
        (
            "SELECT sum(price), max(rate), avg(price) FROM item",
            vec![2, 3, 0],
        ),
        (
            "SELECT price + rate, price * rate, price * n FROM item",
            vec![3, 5, 2],
        ),
        ("SELECT price * $1 FROM item", vec![2]),
    ] {
        let [answer, apart] = asked.held().sql(text, &three).unwrap();
        assert_eq!(scales(&answer), wanted, "{text}");
        assert_eq!(apart.columns(), answer.columns(), "{text}");
    }
    for (text, wanted) in [
        ("MATCH (i:item) RETURN i.price, i.name AS name", vec![2, 0]),
        (
            "MATCH (i:item) LET a = i.rate, z = i.price RETURN z, a",
            vec![2, 3],
        ),
        (
            "MATCH (i:item) RETURN i.price AS z, i.rate AS a NEXT RETURN *",
            vec![2, 3],
        ),
        ("MATCH (i:item) RETURN i.price / 3 AS third", vec![0]),
        ("MATCH (i) RETURN i.price AS unknown", vec![0]),
    ] {
        let answer = asked.held().gql(text, &three).unwrap();
        let columns: Vec<_> = answer
            .columns()
            .iter()
            .map(|one| (one.name(), one.scale()))
            .collect();
        assert_eq!(scales(&answer), wanted, "{text}: {columns:?}");
    }
}

#[test]
fn a_change_concerns_who_knows_a_label_that_it_has_a_say_in() {
    let known = |tables: &[&str]| {
        let mut asked = Asked::default();
        asked.does("CREATE TABLE a (k INT PRIMARY KEY, n INT)");
        asked.does("CREATE INDEX by_k ON a (k)");
        for table in tables {
            asked.does(table);
        }
        asked.held().catalog().clone()
    };
    let older = known(&[]);
    for tables in [
        &[][..],
        &["CREATE TABLE b (k INT PRIMARY KEY)"],
        &["CREATE TABLE b (k INT)", "CREATE INDEX c ON b (k)"],
        &[
            "CREATE TABLE b (k INT PRIMARY KEY)",
            "CREATE EDGE TABLE c (FROM b TO b)",
        ],
    ] {
        assert!(!known(tables).concerns(&older), "{tables:?}");
    }
    for table in [
        "CREATE TABLE b (k INT REFERENCES a (k))",
        "CREATE EDGE TABLE b (FROM a TO a)",
        "ALTER TABLE a ADD COLUMN m INT",
        "CREATE INDEX b ON a (n)",
        "DROP INDEX by_k",
        "DROP TABLE a",
    ] {
        assert!(known(&[table]).concerns(&older), "{table}");
    }
}

#[test]
fn what_is_null_stays_so_when_a_table_gets_another_column() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE t (k INT PRIMARY KEY, a INT DEFAULT 5)");
    asked.changes("INSERT INTO t VALUES (1, NULL)");
    asked.changes("INSERT INTO t (k) VALUES (2)");
    asked.does("ALTER TABLE t ADD COLUMN b INT DEFAULT 7");
    let rows = asked.sql("SELECT a, b FROM t ORDER BY k");
    assert_eq!(
        rows,
        [
            [Value::Null, Value::Int32(7)],
            [Value::Int32(5), Value::Int32(7)]
        ]
    );
}
