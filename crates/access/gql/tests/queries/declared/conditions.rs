//! What a table has each of its rows meet.

use oleaph_gql::Value;

use super::text;
use crate::graph::asked::Asked;

const ITEM: &str = "CREATE TABLE item (no INTEGER PRIMARY KEY, price INTEGER CHECK (price > 0), \
                    was INTEGER, name TEXT DEFAULT 'tea' CONSTRAINT called CHECK (length(name) < 6), \
                    CHECK (was IS NULL OR was > price), CHECK (no <> 13 -- unlucky
                    ))";

/// Why rows that are there keep a condition from being declared.
const UNMET: &str = "a row of the table item does not meet";

fn items() -> Asked {
    let mut asked = Asked::default();
    asked.does(ITEM);
    asked.changes("INSERT INTO item (no, price, was) VALUES (1, 5, 7), (2, NULL, 1)");
    asked
}

/// The `column` of each item, by its number.
fn all(asked: &Asked, column: &str) -> Vec<Value> {
    let rows = asked.sql(&format!("SELECT {column} FROM item ORDER BY no"));
    rows.into_iter().flatten().collect()
}

//= docs/tables.md#what-a-table-checks
//# `CHECK (price > 0)` refuses rows for which the condition is false. A row
//# whose missing value leaves it unknown passes.
#[test]
fn a_row_for_which_a_condition_is_false_does_not_come_to_be() {
    let mut asked = items();
    for (values, name) in [
        ("(3, 0, NULL, 'x')", "item_price_check"),
        ("(3, 5, 5, 'x')", "item_check"),
        ("(3, 5, 6, 'coffee')", "called"),
        ("(13, 5, 6, 'x')", "item_no_check"),
        ("(3, 1, 2, 'x'), (4, 2, 1, 'x')", "item_check"),
    ] {
        let insert = format!("INSERT INTO item VALUES {values}");
        asked.change_fails(&insert, &format!("the table item does not meet {name}"));
    }
    asked.gql_fails("INSERT (:item {no: 3, price: -1})", "item_price_check");
    asked.change_fails("INSERT INTO item (price) VALUES (-1)", "may not be null");
    assert_eq!(all(&asked, "no").len(), 2);
}

#[test]
fn a_row_goes_on_to_meet_what_it_met() {
    let mut asked = items();
    asked.change_fails("UPDATE item SET price = 7 WHERE no = 1", "item_check");
    asked.change_fails("UPDATE item SET was = 5 WHERE no = 1", "item_check");
    asked.change_fails("UPDATE item SET price = price - 5", "item_price_check");
    asked.gql_fails("MATCH (i:item {no: 1}) SET i.name = 'coffee'", "called");
    asked.changes("UPDATE item SET price = 8, was = 9 WHERE no = 1");
    asked.changes("UPDATE item SET price = NULL");
    asked.writes("MATCH (i:item) REMOVE i.was, i.name");
    let upsert = "INSERT INTO item (no, price) VALUES (1, 3) ON CONFLICT (no) DO UPDATE SET price";
    asked.change_fails(&format!("{upsert} = -excluded.price"), "item_price_check");
    asked.changes(&format!("{upsert} = excluded.price"));
    assert_eq!(all(&asked, "price"), [Value::Int32(3), Value::Null]);
    asked.writes("INSERT (:thing {no: 13, price: -1})");
    asked.gql_fails("MATCH (t:thing) SET t:item", "item_price_check");
}

#[test]
fn the_rows_that_are_there_are_to_meet_a_new_condition() {
    let mut asked = items();
    let cheap = "ALTER TABLE item ADD CONSTRAINT cheap CHECK (price < 5)";
    asked.sql_fails(cheap, UNMET);
    asked.changes("UPDATE item SET price = 5, was = 6");
    asked.changes("UPDATE item SET price = 4");
    asked.does(cheap);
    asked.change_fails("UPDATE item SET price = 5", "cheap");
    asked.sql_fails(cheap, "called cheap");
    asked.sql_fails(
        "ALTER TABLE item ADD CONSTRAINT cheap UNIQUE (price)",
        "called cheap",
    );
    asked.does("ALTER TABLE item DROP CONSTRAINT cheap");
    asked.changes("UPDATE item SET price = 5");
    asked.sql_fails("ALTER TABLE item DROP CONSTRAINT cheap", "called cheap");
    asked.does("ALTER TABLE item ADD CHECK (price < 6), ADD CHECK (was < 7)");
    asked.change_fails("INSERT INTO item (no, was) VALUES (3, 7)", "item_was_check");
    let again = "INSERT INTO item (no, price) VALUES (3, 6)";
    asked.change_fails(again, "item_price_check1");
}

#[test]
fn a_new_column_comes_with_conditions() {
    let mut asked = items();
    let size = "ALTER TABLE item ADD COLUMN size INTEGER DEFAULT 3";
    asked.sql_fails(&format!("{size} CHECK (size > 3)"), UNMET);
    asked.sql_fails(&format!("{size} CHECK (size > price)"), UNMET);
    asked.change_fails("UPDATE item SET size = 1", "size");
    asked.does(&format!("{size} CHECK (size > 2) CHECK (size < 9)"));
    asked.change_fails("UPDATE item SET size = 2", "item_size_check");
    asked.change_fails("UPDATE item SET size = 9", "item_size_check1");
    asked.does("ALTER TABLE item DROP COLUMN size");
    asked.does(&format!("{size} CHECK (size < 4)"));
    asked.change_fails("UPDATE item SET size = 4", "item_size_check");
}

#[test]
fn a_condition_says_what_is_written_of_a_column_of_another_type() {
    let mut asked = items();
    asked.does("ALTER TABLE item ADD CHECK (was / 2 < 4)");
    asked.changes("UPDATE item SET was = 7, price = 5");
    asked.sql_fails(
        "ALTER TABLE item ALTER COLUMN price TYPE TEXT",
        "operator does not exist: text > integer",
    );
    asked.does("ALTER TABLE item ALTER COLUMN was TYPE DOUBLE PRECISION");
    asked.changes("UPDATE item SET was = 7.5");
    asked.change_fails("UPDATE item SET was = 8", "item_was_check");
    asked.does("ALTER TABLE item ALTER COLUMN price TYPE BIGINT");
    asked.change_fails("UPDATE item SET price = 0", "item_price_check");
    asked.change_fails("UPDATE item SET price = 8", "item_check");
    let floor = "ALTER TABLE item ALTER COLUMN was TYPE BIGINT, ADD CHECK (was < 7)";
    asked.sql_fails(floor, UNMET);
    asked.changes("UPDATE item SET was = 7.25");
}

#[test]
fn a_condition_is_of_the_row_and_nothing_else() {
    let mut asked = Asked::default();
    for (says, why) in [
        ("made < now()", "who asks or when"),
        ("name = current_user", "who asks or when"),
        ("count(*) > 0", ""),
        ("no IN (SELECT 1)", ""),
        ("size > 0", "size"),
    ] {
        let table = "CREATE TABLE item (no INTEGER, made TIMESTAMPTZ, name TEXT, CHECK";
        asked.sql_fails(&format!("{table} ({says}))"), why);
    }
}

#[test]
fn edges_meet_conditions_too() {
    let mut asked = items();
    asked.does(
        "CREATE EDGE TABLE beside (FROM item TO item, far INTEGER STORAGE INLINE CHECK (far > 0), \
         why TEXT, CHECK (why <> ''))",
    );
    asked.writes("MATCH (a:item {no: 1}), (b:item {no: 2}) INSERT (a)-[:beside {far: 1}]->(b)");
    asked.gql_fails(
        "MATCH (a:item {no: 1}), (b:item {no: 2}) INSERT (a)-[:beside {far: 0}]->(b)",
        "beside_far_check",
    );
    asked.change_fails("UPDATE beside SET why = ''", "beside_why_check");
    asked.change_fails("UPDATE beside SET far = -1", "beside_far_check");
    asked.changes("UPDATE beside SET why = 'so', far = 2");
    let far = "ALTER TABLE beside ADD CHECK (far > 2)";
    asked.sql_fails(far, "a row of the table beside does not meet");
}

#[test]
fn what_follows_from_a_change_meets_conditions() {
    let mut asked = items();
    asked.does(
        "CREATE TABLE bought (no INTEGER PRIMARY KEY, \
         what INTEGER REFERENCES item ON DELETE SET NULL, CHECK (what IS NOT NULL))",
    );
    asked.changes("INSERT INTO bought VALUES (1, 1)");
    asked.change_fails("DELETE FROM item WHERE no = 1", "bought_what_check");
    asked.changes("DELETE FROM item WHERE no = 2");
    assert_eq!(all(&asked, "name"), [text("tea")]);
}

//= docs/tables.md#changing-a-table-that-is-in-use
//# With `NOT VALID`, a check or a foreign key binds the rows that are written
//# from then on, and those that are there are not read.
#[test]
fn a_condition_binds_what_is_written_and_later_all() {
    let mut asked = items();
    let cheap = "ALTER TABLE item ADD CONSTRAINT cheap CHECK (price < 5) NOT VALID";
    asked.does(cheap);
    asked.sql_fails(cheap, "called cheap");
    asked.change_fails("INSERT INTO item (no, price) VALUES (3, 6)", "cheap");
    // A row that does not meet it is written no more as it is, whatever changes.
    asked.change_fails("UPDATE item SET name = 'milk' WHERE no = 1", "cheap");
    asked.changes("UPDATE item SET name = 'milk' WHERE no = 2");
    asked.does("ALTER TABLE item RENAME CONSTRAINT cheap TO low");
    // Nor is it looked at when something else comes to hold.
    asked.does("ALTER TABLE item ALTER COLUMN price TYPE BIGINT");
    asked.does("ALTER TABLE item ADD CHECK (price < 6)");

    let all = "ALTER TABLE item VALIDATE CONSTRAINT low";
    asked.sql_fails(all, UNMET);
    asked.changes("INSERT INTO item (no, price) VALUES (3, 4)");
    asked.change_fails("UPDATE item SET name = 'milk' WHERE no = 1", "low");
    asked.changes("UPDATE item SET price = 4 WHERE no = 1");
    asked.does(all);
    asked.does(all);
    asked.does("ALTER TABLE item ALTER COLUMN price TYPE INTEGER");
    asked.change_fails("UPDATE item SET price = 5 WHERE no = 1", "low");
    asked.sql_fails(
        "ALTER TABLE item VALIDATE CONSTRAINT none",
        "no constraint called none",
    );
    asked.sql_fails(
        "ALTER TABLE item VALIDATE CONSTRAINT item_pkey",
        "VALIDATE CONSTRAINT of a key",
    );
    asked.does("ALTER TABLE item DROP CONSTRAINT low");
    asked.changes("UPDATE item SET price = 5 WHERE no = 1");
}
