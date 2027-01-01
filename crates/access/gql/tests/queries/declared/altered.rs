//! Columns that are declared anew, and what the rows have in them then.

use oleaph_gql::Value;

use super::text;
use crate::graph::asked::Asked;

const ITEM: &str = "CREATE TABLE item (no INTEGER PRIMARY KEY, name TEXT, price TEXT DEFAULT '5', \
                    much SMALLINT NOT NULL DEFAULT 1)";

fn items() -> Asked {
    let mut asked = Asked::default();
    asked.does(ITEM);
    asked.changes("INSERT INTO item (no, name, price) VALUES (1, 'tea', '30'), (2, NULL, NULL)");
    asked
}

/// The `column` of each item, by its number.
fn all(asked: &Asked, column: &str) -> Vec<Value> {
    let rows = asked.sql(&format!("SELECT {column} FROM item ORDER BY no"));
    rows.into_iter().flatten().collect()
}

#[test]
fn a_column_comes_to_need_something_and_does_no_more() {
    let mut asked = items();
    asked.sql_fails(
        "ALTER TABLE item ALTER COLUMN name SET NOT NULL",
        "name of the table item may not be null",
    );
    asked.changes("INSERT INTO item (no) VALUES (3)");
    asked.changes("UPDATE item SET name = 'milk' WHERE name IS NULL");
    for _ in 0..2 {
        asked.does("ALTER TABLE item ALTER COLUMN name SET NOT NULL");
        asked.change_fails("INSERT INTO item (no) VALUES (4)", "may not be null");
        asked.gql_fails("MATCH (i:item) REMOVE i.name", "may not be null");
    }
    for _ in 0..2 {
        asked.does("ALTER TABLE item ALTER COLUMN name DROP NOT NULL");
    }
    asked.changes("INSERT INTO item (no) VALUES (4)");
    assert_eq!(all(&asked, "name")[3], Value::Null);
    asked.sql_fails(
        "ALTER TABLE item ALTER COLUMN no DROP NOT NULL",
        "a primary key is of columns that are NOT NULL",
    );
    asked.sql_fails(
        "ALTER TABLE item ALTER COLUMN size SET NOT NULL",
        "no column called size",
    );
    asked.sql_fails(
        "ALTER TABLE items ALTER COLUMN no SET NOT NULL",
        "no table called items",
    );
}

#[test]
fn a_column_says_something_else_of_rows_that_say_nothing() {
    let mut asked = items();
    asked.does("ALTER TABLE item ALTER COLUMN name SET DEFAULT 'none'");
    asked.changes("INSERT INTO item (no) VALUES (3)");
    asked.does("ALTER TABLE item ALTER COLUMN name DROP DEFAULT");
    asked.changes("INSERT INTO item (no) VALUES (4)");
    let names = [text("tea"), Value::Null, text("none"), Value::Null];
    assert_eq!(all(&asked, "name"), names, "what was there stays");
    asked.sql_fails(
        "ALTER TABLE item ALTER COLUMN much SET DEFAULT 'many'",
        "invalid input syntax for type smallint: \"many\"",
    );
}

#[test]
fn what_is_there_is_brought_to_another_type() {
    let mut asked = items();
    asked.does("ALTER TABLE item ALTER COLUMN price TYPE BIGINT");
    asked.changes("INSERT INTO item (no) VALUES (3)");
    let prices = [Value::Int64(30), Value::Null, Value::Int64(5)];
    assert_eq!(all(&asked, "price"), prices);
    asked.does("ALTER TABLE item ALTER COLUMN price SET DATA TYPE TEXT");
    assert_eq!(all(&asked, "price"), [text("30"), Value::Null, text("5")]);

    asked.changes("INSERT INTO item (no, price, much) VALUES (4, 'dear', 200)");
    asked.sql_fails(
        "ALTER TABLE item ALTER COLUMN price TYPE INTEGER",
        "a value for price of the table item",
    );
    asked.sql_fails("ALTER TABLE item ALTER COLUMN much TYPE DATE", "");
    asked.does("ALTER TABLE item ALTER COLUMN no TYPE BIGINT");
    assert_eq!(all(&asked, "no")[..2], [Value::Int64(1), Value::Int64(2)]);
    asked.change_fails("INSERT INTO item (no) VALUES (4)", "only one may");
}

#[test]
fn a_column_with_an_index_holds_no_documents() {
    let mut asked = items();
    asked.does("CREATE TABLE note (no INTEGER PRIMARY KEY, said TEXT, title TEXT UNIQUE)");
    asked.sql_fails(
        "ALTER TABLE note ALTER COLUMN title TYPE JSONB",
        "an index of a column of this type",
    );
    asked.does("ALTER TABLE note ALTER COLUMN said TYPE JSONB");
}

#[test]
fn a_statement_makes_several_changes_or_none() {
    let mut asked = items();
    asked.sql_fails(
        "ALTER TABLE item ADD COLUMN size INTEGER, ALTER COLUMN name SET NOT NULL",
        "name of the table item may not be null",
    );
    asked.change_fails("INSERT INTO item (no, size) VALUES (9, 1)", "size");
    asked.does(
        "ALTER TABLE item ADD COLUMN size INTEGER DEFAULT 7, ALTER COLUMN size TYPE TEXT, \
         DROP COLUMN name, ADD CONSTRAINT one UNIQUE (size, no)",
    );
    assert_eq!(all(&asked, "size"), [text("7"), text("7")]);
    asked.change_fails("INSERT INTO item (no, name) VALUES (9, 'x')", "name");
    asked.sql_fails(
        "ALTER TABLE item DROP CONSTRAINT one, DROP CONSTRAINT one",
        "no constraint called one",
    );
    asked.does("ALTER TABLE item DROP CONSTRAINT one");
}

#[test]
fn a_new_column_that_has_the_time_by_default_has_that_of_its_statement() {
    let mut asked = items();
    asked.does(
        "ALTER TABLE item ADD COLUMN made TIMESTAMPTZ NOT NULL DEFAULT now(), \
         ADD COLUMN day DATE NOT NULL DEFAULT CURRENT_DATE, \
         ADD COLUMN by TEXT NOT NULL DEFAULT CURRENT_USER",
    );
    assert_eq!(all(&asked, "by"), [text("ann"), text("ann")]);
    let made = "extract(epoch FROM made)::bigint::text || ' ' || day::text";
    let wanted = text("1767225600 2026-01-01");
    assert_eq!(all(&asked, made), [wanted.clone(), wanted]);
    // A date is what is left of it, and a text is nothing of the kind.
    asked.does("ALTER TABLE item ADD COLUMN again DATE DEFAULT now()");
    assert_eq!(
        all(&asked, "again = day"),
        [Value::Bool(true), Value::Bool(true)]
    );
    let other = "ALTER TABLE item ADD COLUMN other TEXT DEFAULT now()";
    asked.sql_fails(other, "a default that is");
    let given = "ALTER TABLE item ADD COLUMN given INT DEFAULT $1";
    asked.sql_fails(given, "1");
}

#[test]
fn the_columns_of_a_primary_key_come_to_need_something() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no INTEGER, at SMALLINT)");
    asked.changes("INSERT INTO item VALUES (1, 1), (1, 2), (2, NULL)");
    let key = "ALTER TABLE item ADD PRIMARY KEY (no, at)";
    asked.sql_fails(key, "at of the table item may not be null");
    asked.changes("INSERT INTO item VALUES (NULL, 7)");
    asked.changes("DELETE FROM item WHERE no IS NULL OR at IS NULL");
    asked.does(key);
    asked.change_fails("INSERT INTO item (at) VALUES (1)", "may not be null");
    asked.change_fails("INSERT INTO item VALUES (1, 2)", "only one may");
}

#[test]
fn a_column_that_others_name_or_that_numbers_rows_stays_what_it_is() {
    let mut asked = Asked::default();
    asked.does(
        "CREATE TABLE item (no INTEGER PRIMARY KEY, nth INTEGER GENERATED ALWAYS AS IDENTITY, \
                also SERIAL, own INTEGER GENERATED BY DEFAULT AS IDENTITY, at SMALLINT)",
    );
    asked.does("CREATE TABLE bought (what INTEGER REFERENCES item (no), many SMALLINT)");
    // What nobody names is another matter.
    asked.does("ALTER TABLE item ALTER COLUMN at TYPE INTEGER");
    asked.does("ALTER TABLE item ALTER COLUMN own TYPE BIGINT");
    asked.does("ALTER TABLE bought ALTER COLUMN many TYPE INTEGER");
    for query in [
        "ALTER TABLE item ALTER COLUMN no TYPE BIGINT",
        "ALTER TABLE bought ALTER COLUMN what TYPE BIGINT",
    ] {
        asked.sql_fails(query, "the constraint bought_what_fkey needs that");
    }
    for query in [
        "ALTER TABLE item ALTER COLUMN nth DROP DEFAULT",
        "ALTER TABLE item ALTER COLUMN nth SET DEFAULT 4",
        "ALTER TABLE item ALTER COLUMN own DROP DEFAULT",
        "ALTER TABLE item ALTER COLUMN also TYPE TEXT",
    ] {
        asked.sql_fails(query, "number");
    }
    asked.does("ALTER TABLE item ALTER COLUMN also DROP DEFAULT, ALTER COLUMN also DROP NOT NULL");
    asked.changes("INSERT INTO item (no) VALUES (1)");
    assert_eq!(all(&asked, "also"), [Value::Null]);
}

#[test]
fn a_column_comes_to_number_rows_and_does_no_more() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE item (no INTEGER NOT NULL, name TEXT NOT NULL, at INTEGER)");
    for (column, why) in [
        ("at", "an identity that is not NOT NULL"),
        ("name", "numbers of rows that are of this type"),
    ] {
        let numbered = "ADD GENERATED ALWAYS AS IDENTITY";
        let text = format!("ALTER TABLE item ALTER COLUMN {column} {numbered}");
        asked.sql_fails(&text, why);
    }
    asked.does("ALTER TABLE item ALTER COLUMN no ADD GENERATED ALWAYS AS IDENTITY");
    let again = "ALTER TABLE item ALTER COLUMN no ADD GENERATED ALWAYS AS IDENTITY";
    asked.sql_fails(again, "an identity that has a default already");
    asked.changes("INSERT INTO item (name) VALUES ('tea')");
    assert_eq!(all(&asked, "no"), [Value::Int32(1)]);
    let own = "INSERT INTO item (no, name) VALUES (7, 'milk')";
    asked.change_fails(own, "no value but its own");
    asked.does("ALTER TABLE item ALTER COLUMN no SET GENERATED BY DEFAULT");
    asked.changes(own);
    asked.does("ALTER TABLE item ALTER COLUMN no DROP IDENTITY");
    asked.change_fails("INSERT INTO item (name) VALUES ('ham')", "may not be null");
    asked.does("ALTER TABLE item ALTER COLUMN no DROP IDENTITY IF EXISTS");
    for change in ["DROP IDENTITY", "SET GENERATED ALWAYS"] {
        let text = format!("ALTER TABLE item ALTER COLUMN no {change}");
        asked.sql_fails(&text, "identity");
    }
}
