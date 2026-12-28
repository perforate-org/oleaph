//! The graph as tables: SQL whose answers are written out.

mod aggregates;
mod asides;
mod beside;
mod compared;
mod documents;
mod drawn;
mod functions;
mod groupings;
mod joins;
mod kinds;
mod operators;
mod recursive;
mod returned;
mod spoken;
mod windows;

use std::collections::BTreeMap;

use oleaph_gql::{Answer, ResultColumn, Text, Unfit, Value};

use crate::graph::asked::Asked;
use crate::graph::{Failed, Held};

/// Tables of people and cities, and who lives where.
const TABLES: &[&str] = &[
    "CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT, age INTEGER, city TEXT)",
    "CREATE TABLE city (id INTEGER PRIMARY KEY, name TEXT, size INTEGER)",
    "CREATE EDGE TABLE lives (FROM person TO city, since INTEGER)",
];

/// What is in them.
const ROWS: &[&str] = &[
    "INSERT INTO person VALUES
     (1, 'ann', 30, 'oslo'), (2, 'bob', 41, 'rome'), (3, 'cid', NULL, 'pisa'), (4, 'dan', 25, NULL)",
    "INSERT INTO city VALUES (10, 'oslo', 7), (20, 'rome', NULL), (30, 'bern', 1)",
    "INSERT INTO lives (src, dst, since) VALUES (1, 10, 2001), (1, 20, 2002), (2, 20, 2003), (4, 30, 2004)",
];

/// Those tables with their rows.
fn people() -> Asked {
    let mut asked = Asked::default();
    for table in TABLES {
        asked.does(table);
    }
    for rows in ROWS {
        asked.changes(rows);
    }
    asked
}

/// People in towns, some of whom know others.
fn towns() -> Held {
    let mut held = Held::new(&[], &[], &[]);
    let made = "INSERT (ada:Person {name: 'Ada', age: 31}), (bob:Person {name: 'Bob', age: 25}), \
                (cyd:Person {name: 'Cyd'}), (rome:Town {name: 'Rome'}), \
                (ada)-[:KNOWS {since: 2001}]->(bob), (ada)-[:KNOWS {since: 2010}]->(cyd), \
                (bob)-[:KNOWS]->(cyd), (ada)-[:LIVES]->(rome), (cyd)-[:LIVES]->(rome), \
                (rome)-[:ROAD {km: 7}]->(rome)";
    let _made = held.edit(made, &BTreeMap::new()).unwrap();
    held
}

/// `value` as its text.
fn shown(value: &Value) -> String {
    if *value == Value::Null {
        "-".to_owned()
    } else if let Value::Text(text) = value {
        text.clone()
    } else if let Some(number) = value.as_i128() {
        number.to_string()
    } else if let Some(number) = value.as_f64() {
        number.to_string()
    } else {
        format!("{value:?}")
    }
}

/// The rows of `answer`: the values of one apart by commas, and the rows by
/// semicolons.
fn told(answer: &Answer) -> String {
    let row = |row: &Vec<Value>| row.iter().map(shown).collect::<Vec<_>>().join(", ");
    answer.rows().iter().map(row).collect::<Vec<_>>().join("; ")
}

/// The rows of `answer`, whatever their order.
fn sorted(answer: &Answer) -> Vec<String> {
    let mut rows: Vec<_> = answer.rows().iter().map(|row| format!("{row:?}")).collect();
    rows.sort();
    rows
}

/// What `text`, whose parameter is 25, finds in `held`, wherever it is asked.
fn found(held: &Held, text: &str) -> String {
    let parameters = BTreeMap::from([("1".to_owned(), Value::Int64(25))]);
    match held.sql(text, &parameters) {
        Ok([answer, apart]) => {
            assert_eq!(sorted(&answer), sorted(&apart), "{text}");
            told(&answer)
        }
        Err(failed) => failed.to_string(),
    }
}

/// Statements that read, and their rows.
const ANSWERS: &[(&str, &str)] = &[
    ("SELECT name FROM person ORDER BY name", "Ada; Bob; Cyd"),
    // A table is read without regard to case, and a column that nothing
    // declares as it is written.
    ("SELECT \"name\" FROM PERSON WHERE age > 30", "Ada"),
    ("SELECT name FROM ghosts", ""),
    // Integers divide towards zero, and only they do.
    ("SELECT 5 / 2, -5 / 2, 5 / 2.0, 5 / 0.5", "2, -2, 2.5, 10"),
    ("SELECT age / 10 FROM person ORDER BY 1", "2; 3; -"),
    (
        "SELECT age / 10, count(*) FROM person GROUP BY 1 ORDER BY 1",
        "2, 1; 3, 1; -, 1",
    ),
    (
        "SELECT name FROM person WHERE age / $1 = 1 ORDER BY name",
        "Ada; Bob",
    ),
    // One row that there is without a table may be left out.
    ("SELECT 1 WHERE 1 = 2", ""),
    ("SELECT 1 WHERE $1 = 25", "1"),
    ("SELECT count(*) WHERE false", "0"),
    (
        "SELECT 1 WHERE EXISTS (SELECT 1 FROM person WHERE age > 90) UNION ALL SELECT 2",
        "2",
    ),
    (
        "SELECT name FROM person WHERE EXISTS (SELECT 1 WHERE person.age > 30)",
        "Ada",
    ),
    // All rows are one group where nothing says otherwise.
    ("SELECT 1 FROM person HAVING true", "1"),
    ("SELECT 1 FROM person HAVING false", ""),
    (
        "SELECT name, age FROM person ORDER BY age DESC NULLS LAST",
        "Ada, 31; Bob, 25; Cyd, -",
    ),
    ("SELECT name FROM person WHERE age IS NULL", "Cyd"),
    (
        "SELECT name FROM person WHERE name LIKE '%d%' ORDER BY name",
        "Ada; Cyd",
    ),
    (
        "SELECT name FROM person WHERE name IN ('Ada', 'Cyd') ORDER BY 1",
        "Ada; Cyd",
    ),
    (
        "SELECT name FROM person WHERE name NOT IN ('Ada', 'Dan') ORDER BY name",
        "Bob; Cyd",
    ),
    ("SELECT name FROM person WHERE age NOT IN (31, NULL)", ""),
    ("SELECT name FROM person WHERE name ILIKE 'a_A'", "Ada"),
    (
        "SELECT name FROM person WHERE name NOT LIKE 'A%' ORDER BY name",
        "Bob; Cyd",
    ),
    (
        "SELECT name FROM person WHERE name LIKE 'A!%' ESCAPE '!'",
        "",
    ),
    (
        "SELECT name FROM person ORDER BY name LIMIT 1 OFFSET 1",
        "Bob",
    ),
    ("SELECT name FROM person WHERE age BETWEEN 25 AND 30", "Bob"),
    ("SELECT DISTINCT dst FROM lives WHERE src = dst", ""),
    (
        "SELECT count(*), sum(age), min(name) FROM person",
        "3, 56, Ada",
    ),
    ("SELECT avg(age) FROM person", "28"),
    ("SELECT upper(name) FROM person WHERE age = $1", "BOB"),
    (
        "SELECT CASE WHEN age > 30 THEN 'old' ELSE 'young' END AS how, count(*) \
         FROM person GROUP BY how ORDER BY how",
        "old, 1; young, 2",
    ),
    // A label of edges is a table of them.
    ("SELECT since FROM knows ORDER BY since", "2001; 2010; -"),
    ("SELECT count(*) FROM knows", "3"),
    ("SELECT count(*) FROM knows WHERE since > 2005", "1"),
    (
        "SELECT src, count(*) AS many FROM knows GROUP BY src HAVING count(*) > 5",
        "",
    ),
    (
        "SELECT count(*) FROM knows a JOIN knows b ON a.dst = b.src",
        "1",
    ),
    (
        "SELECT count(*) FROM knows a, lives b WHERE a.dst = b.src",
        "2",
    ),
    // Edges that end where they begin, and none that do.
    ("SELECT km FROM road WHERE src = dst", "7"),
    ("SELECT count(*) FROM knows WHERE src = dst", "0"),
    (
        "SELECT a.km + b.km FROM road a JOIN road b ON a.dst = b.src",
        "14",
    ),
    // Tables without an edge between them.
    (
        "SELECT p.name, t.name FROM person p CROSS JOIN town t WHERE p.age = 25",
        "Bob, Rome",
    ),
    (
        "SELECT a.name, b.name FROM person a LEFT JOIN person b ON b.age > a.age ORDER BY 1",
        "Ada, -; Bob, Ada; Cyd, -",
    ),
    // The graph as a table.
    (
        "SELECT t.who, count(*) AS friends \
         FROM GRAPH_TABLE (MATCH (a:Person)-[:KNOWS]->(b:Person) \
                           COLUMNS (a.name AS who, b.name AS friend)) AS t \
         GROUP BY t.who ORDER BY friends DESC",
        "Ada, 2; Bob, 1",
    ),
    // Queries within others.
    (
        "SELECT name FROM person p WHERE age = (SELECT max(q.age) FROM person q)",
        "Ada",
    ),
    (
        "SELECT name FROM person p WHERE EXISTS (SELECT 1 FROM person q WHERE q.age > p.age)",
        "Bob",
    ),
    (
        "SELECT name FROM person WHERE name NOT IN (SELECT q.name FROM person q WHERE q.age > 30) \
         ORDER BY name",
        "Bob; Cyd",
    ),
];

#[test]
fn sql_reads_the_graph_as_tables() {
    let held = towns();
    let mut wrong = Vec::new();
    for (text, wanted) in ANSWERS {
        let found = found(&held, text);
        if found != *wanted {
            wrong.push(format!("{text}\n  wanted {wanted}\n  found  {found}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn sql_changes_the_graph_as_tables() {
    let mut held = towns();
    let _new = held
        .sql_edit("INSERT INTO person (name, age) VALUES ('Dan', 50), ('Eve', NULL)")
        .unwrap();
    let people = "SELECT name, age FROM person ORDER BY name";
    assert_eq!(
        found(&held, people),
        "Ada, 31; Bob, 25; Cyd, -; Dan, 50; Eve, -"
    );
    let _older = held
        .sql_edit("UPDATE person SET age = age + 1 WHERE age < 40")
        .unwrap();
    assert_eq!(
        found(&held, people),
        "Ada, 32; Bob, 26; Cyd, -; Dan, 50; Eve, -"
    );
    let _gone = held.sql_edit("DELETE FROM person WHERE age = 50").unwrap();
    assert_eq!(found(&held, people), "Ada, 32; Bob, 26; Cyd, -; Eve, -");
    // The same of edges.
    let _known = held
        .sql_edit("UPDATE knows SET since = 1999 WHERE since IS NULL")
        .unwrap();
    let _forgotten = held
        .sql_edit("DELETE FROM knows WHERE since > 2005")
        .unwrap();
    assert_eq!(
        found(&held, "SELECT since FROM knows ORDER BY since"),
        "1999; 2001"
    );
    // A table comes to be with its first row.
    let _first = held
        .sql_edit("INSERT INTO pets (name) VALUES ('Rex')")
        .unwrap();
    assert_eq!(found(&held, "SELECT name FROM Pets"), "Rex");
}

#[test]
fn sql_that_cannot_be_asked_is_refused() {
    let held = towns();
    let refused = |text: &str| match held.sql(text, &BTreeMap::new()) {
        Err(Failed::Unfit(unfit)) => unfit,
        other => panic!("{text}: {other:?}"),
    };
    for text in [
        "SELECT",
        "SELECT 1; SELECT 2",
        "SELECT * FROM person",
        "SELECT name, count(*) FROM person GROUP BY age",
    ] {
        assert!(matches!(refused(text), Unfit::Sql(_)), "{text}");
    }
    let defines = refused("CREATE TABLE t (a int)");
    assert!(matches!(defines, Unfit::Defining(_)), "{defines:?}");
    let edits = refused("DELETE FROM person");
    assert!(matches!(edits, Unfit::Refused(_)), "{edits:?}");
}

#[test]
fn sql_calls_columns_the_same() {
    let held = towns();
    let text = "SELECT a.name, b.name FROM person a, person b WHERE a.age > b.age ORDER BY 2";
    let [answer, _] = held.sql(text, &BTreeMap::new()).unwrap();
    let names: Vec<_> = answer.columns().iter().map(ResultColumn::name).collect();
    assert_eq!(names, ["name", "name"]);
    assert_eq!(told(&answer), "Ada, Bob");
}

#[test]
fn sql_among_edits_sees_what_they_changed() {
    let mut held = towns();
    let insert = "INSERT INTO person (name, age) VALUES ('Zed', 99)";
    let texts = [insert, "SELECT name FROM person WHERE age = 99"].map(Text::sql);
    let answers = held.edits_of(&texts).unwrap();
    let answers: Vec<_> = answers.iter().map(told).collect();
    assert_eq!(answers, ["", "Zed"]);
}
