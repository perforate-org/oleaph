//! Triggers, which make a row another before it is written.

use std::collections::BTreeMap;

use oleaph_gql::{Allowed, Catalog, Extent, Permit, Right, Selected, Text};

use crate::graph::asked::{Asked, listed};
use crate::graph::name;

/// A table whose rows a trigger numbers and another keeps from some.
fn there() -> Asked {
    let mut asked = Asked::default();
    for text in [
        "CREATE TABLE item (no INT PRIMARY KEY, name TEXT, size INT DEFAULT 1, seen INT, \
         twice INT GENERATED ALWAYS AS (size * 2) STORED, CHECK (size < 1000))",
        "CREATE FUNCTION marked() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN \
           IF TG_OP = 'INSERT' THEN NEW.seen := 0; \
           ELSE NEW.seen := OLD.seen + 1; END IF; \
           NEW.name := upper(NEW.name); \
           RETURN NEW; \
         END $$",
        "CREATE FUNCTION no_more() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN \
           IF TG_OP = 'DELETE' THEN \
             IF OLD.size > 5 THEN RETURN NULL; END IF; \
             RETURN OLD; \
           END IF; \
           IF NEW.size < 0 THEN RETURN NULL; END IF; \
           RETURN NEW; \
         END $$",
        "CREATE TRIGGER mark BEFORE INSERT OR UPDATE ON item \
         FOR EACH ROW EXECUTE FUNCTION marked()",
        "CREATE TRIGGER spare BEFORE INSERT OR UPDATE OR DELETE ON item \
         FOR EACH ROW EXECUTE FUNCTION no_more()",
    ] {
        asked.does(text);
    }
    asked
}

const ALL: &str = "SELECT no, name, size, seen, twice FROM item ORDER BY no";

//= docs/tables.md#triggers
//# A trigger sees each row before it is written, and what it makes of the row is what is
//# written.
#[test]
fn a_row_is_what_its_triggers_make_of_it() {
    let mut asked = there();
    asked.changes("INSERT INTO item (no, name) VALUES (1, 'a')");
    let told = asked.returned("INSERT INTO item VALUES (2, 'b', 7, 9) RETURNING name, seen, twice");
    assert_eq!(listed(&told), ["B | 0 | 14"]);
    asked.agrees(&[(ALL, "1 | A | 1 | 0 | 2 ; 2 | B | 7 | 0 | 14")]);
    asked.changes("UPDATE item SET size = size + 1, name = 'c' WHERE no = 1");
    asked.changes("UPDATE item SET seen = 70");
    asked.agrees(&[(ALL, "1 | C | 2 | 2 | 4 ; 2 | B | 7 | 1 | 14")]);
}

//= docs/tables.md#triggers
//# Nothing is done to a row of which one returns `NULL`.
#[test]
fn a_row_is_left_out_where_a_trigger_returns_nothing() {
    let mut asked = there();
    let text = "INSERT INTO item VALUES (1, 'a', 3), (2, 'b', -1), (3, 'c', 9) RETURNING no";
    assert_eq!(listed(&asked.returned(text)), ["1", "3"]);
    let less = "UPDATE item SET size = size - 5 RETURNING no, size";
    assert_eq!(listed(&asked.returned(less)), ["3 | 4"]);
    asked.changes("UPDATE item SET size = 8 WHERE no = 1");
    assert_eq!(
        listed(&asked.returned("DELETE FROM item RETURNING no")),
        ["3"]
    );
    asked.agrees(&[(ALL, "1 | A | 8 | 1 | 16")]);
}

#[test]
fn a_row_in_conflict_is_changed_as_its_triggers_have_it() {
    let mut asked = there();
    let put = |no: i64, size: i64| {
        format!(
            "INSERT INTO item (no, name, size) VALUES ({no}, 'a', {size}), (9, 'z', 1) \
             ON CONFLICT (no) DO UPDATE SET size = excluded.size RETURNING no, size, seen"
        )
    };
    assert_eq!(listed(&asked.returned(&put(1, -1))), ["9 | 1 | 0"]);
    assert_eq!(
        listed(&asked.returned(&put(1, 2))),
        ["9 | 1 | 1", "1 | 2 | 0"]
    );
    assert_eq!(listed(&asked.returned(&put(1, -4))), ["9 | 1 | 2"]);
    asked.agrees(&[(ALL, "1 | A | 2 | 0 | 4 ; 9 | Z | 1 | 2 | 2")]);
}

//= docs/tables.md#triggers
//# Whether a row is there already goes by what the triggers make of the new one.
#[test]
fn a_row_is_there_already_by_what_its_triggers_make_of_it() {
    let mut asked = Asked::default();
    for text in [
        "CREATE TABLE person (email TEXT UNIQUE, name TEXT, at INT, \
         no BIGINT GENERATED ALWAYS AS IDENTITY, low TEXT GENERATED ALWAYS AS (lower(name)) STORED)",
        "CREATE UNIQUE INDEX named ON person (lower(name)) WHERE at > 50",
        "CREATE FUNCTION kept() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           IF TG_OP = 'UPDATE' THEN NEW.at := NEW.at + 100; RETURN NEW; END IF; \
           NEW.email := lower(NEW.email); NEW.at := coalesce(NEW.at, 0) + 1; \
           IF NEW.email = '-' THEN RETURN NULL; END IF; \
           RETURN NEW; END $$",
        "CREATE TRIGGER kept BEFORE INSERT OR UPDATE ON person \
         FOR EACH ROW EXECUTE FUNCTION kept()",
    ] {
        asked.does(text);
    }
    let put = |rows: &str| {
        format!(
            "INSERT INTO person (email, name) VALUES {rows} ON CONFLICT (email) DO UPDATE \
             SET name = excluded.name || excluded.low || excluded.at RETURNING email, name, at, no"
        )
    };
    let told = asked.returned(&put("('A', 'Ann')"));
    assert_eq!(listed(&told), ["a | Ann | 1 | 1"]);
    // The number of a row that is left out is drawn all the same.
    let others = asked.returned(&put("('-', 'Bob'), ('a', 'Cy'), ('B', 'Di')"));
    assert_eq!(listed(&others), ["a | Cycy1 | 101 | 1", "b | Di | 1 | 3"]);
    assert!(asked.returned(&put("('-', 'Bob')")).is_empty());
    let text = "INSERT INTO person (email, name, at) VALUES ('C', 'CYCY1', 90), ('D', 'E', 90) \
                ON CONFLICT DO NOTHING RETURNING email, at";
    assert_eq!(listed(&asked.returned(text)), ["d | 91"]);
    let named = "INSERT INTO person (email, name, at) VALUES ('F', 'e', 50) \
                 ON CONFLICT (lower(name)) WHERE at > 50 DO UPDATE \
                 SET email = person.email || 'x' RETURNING email, at, no";
    assert_eq!(listed(&asked.returned(named)), ["dx | 191 | 2"]);
}

//= docs/tables.md#triggers
//# The triggers of a table see it in the order of their names, each as the one before left it.
#[test]
fn triggers_see_a_row_in_the_order_of_their_names() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE t (no INT PRIMARY KEY, said TEXT DEFAULT '')");
    asked.does(
        "CREATE FUNCTION says() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN NEW.said := NEW.said || TG_ARGV[0]; RETURN NEW; END $$",
    );
    for (name, rest) in [
        ("c", "INSERT ON t"),
        ("a", "INSERT OR UPDATE ON t"),
        ("b", "UPDATE OF no ON t"),
        ("d", "UPDATE ON t"),
    ] {
        let when = if name == "d" {
            "WHEN (old.no <> new.no)"
        } else {
            ""
        };
        asked.does(&format!(
            "CREATE TRIGGER {name} BEFORE {rest} FOR EACH ROW {when} EXECUTE FUNCTION says('{name}')"
        ));
    }
    asked.changes("INSERT INTO t VALUES (1)");
    asked.agrees(&[("SELECT * FROM t", "1 | ac")]);
    asked.changes("UPDATE t SET said = '-'");
    asked.agrees(&[("SELECT * FROM t", "1 | -a")]);
    asked.changes("UPDATE t SET no = no, said = '-'");
    asked.agrees(&[("SELECT * FROM t", "1 | -ab")]);
    asked.changes("UPDATE t SET no = 2, said = '-'");
    asked.agrees(&[("SELECT * FROM t", "2 | -abd")]);
    asked.does("DROP TRIGGER a ON t");
    asked.does("DROP TRIGGER IF EXISTS a ON t");
    asked.sql_fails(
        "DROP TRIGGER a ON t",
        "trigger \"a\" for table \"t\" does not exist",
    );
    asked.changes("INSERT INTO t VALUES (3)");
    asked.agrees(&[("SELECT * FROM t WHERE no = 3", "3 | c")]);
}

#[test]
fn what_a_trigger_makes_keeps_to_the_table() {
    let mut asked = there();
    asked.does(
        "CREATE FUNCTION odd() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN \
           IF NEW.seen = 7 THEN RAISE EXCEPTION 'not % of %', NEW.seen, TG_TABLE_NAME; END IF; \
           NEW.size := NEW.size * 100; NEW.no := nullif(NEW.no, 3); RETURN NEW; \
         END $$",
    );
    asked.does("CREATE TRIGGER last BEFORE INSERT ON item FOR EACH ROW EXECUTE FUNCTION odd()");
    asked.change_fails(
        "INSERT INTO item VALUES (1, 'a', 10)",
        "does not meet item_size_check",
    );
    asked.change_fails("INSERT INTO item VALUES (3, 'a', 1)", "no");
    asked.changes("INSERT INTO item VALUES (1, 'a', 2, 6)");
    asked.agrees(&[(ALL, "1 | A | 200 | 0 | 400")]);
    asked.change_fails("INSERT INTO item VALUES (2, 'a', 2, 7)", "not 7 of item");
}

#[test]
fn gql_changes_what_a_trigger_sees_too() {
    let mut asked = there();
    asked
        .writes("INSERT (:item {no: 1, name: 'a', size: 2}), (:item {no: 2, name: 'b', size: -2})");
    asked.writes("MATCH (i:item {no: 1}) SET i.size = 9");
    asked.agrees(&[(ALL, "1 | A | 9 | 1 | 18")]);
    asked.writes("MATCH (i:item) DETACH DELETE i");
    asked.agrees(&[("SELECT count(*) FROM item", "1")]);
}

#[test]
fn rows_that_go_with_others_are_seen_by_their_triggers() {
    let mut asked = there();
    asked.does(
        "CREATE TABLE part (no INT PRIMARY KEY, size INT, \
         item INT REFERENCES item (no) ON DELETE CASCADE, \
         other INT REFERENCES item (no) ON DELETE SET NULL)",
    );
    asked.does(
        "CREATE TRIGGER spare BEFORE INSERT OR UPDATE OR DELETE ON part \
         FOR EACH ROW EXECUTE FUNCTION no_more()",
    );
    asked.changes("INSERT INTO item VALUES (1, 'a', 1), (2, 'b', 1), (3, 'c', 1), (4, 'd', 1)");
    asked.changes("INSERT INTO part VALUES (1, 1, 1, NULL), (2, 9, 2, NULL), (3, 1, NULL, 3)");
    asked.changes("DELETE FROM item WHERE no = 1");
    asked.change_fails("DELETE FROM item WHERE no = 2", "item");
    asked.changes("DELETE FROM item WHERE no = 3");
    asked.agrees(&[(
        "SELECT * FROM part ORDER BY no",
        "2 | 9 | 2 | NULL ; 3 | 1 | NULL | NULL",
    )]);
}

#[test]
fn rows_of_a_table_of_edges_are_seen_too() {
    let mut asked = there();
    for text in [
        "CREATE EDGE TABLE near (FROM item TO item, size INT, seen INT, name TEXT)",
        "CREATE TRIGGER mark BEFORE INSERT OR UPDATE ON near \
         FOR EACH ROW EXECUTE FUNCTION marked()",
        "CREATE TRIGGER spare BEFORE INSERT OR UPDATE OR DELETE ON near \
         FOR EACH ROW EXECUTE FUNCTION no_more()",
    ] {
        asked.does(text);
    }
    asked.writes(
        "INSERT (a:item {no: 1, size: 1}), (b:item {no: 2, size: 1}), \
         (a)-[:near {size: 1, name: 'a'}]->(b), (b)-[:near {size: -1}]->(a), \
         (b)-[:near {size: 9, name: 'c'}]->(a)",
    );
    let all = "SELECT name, size, seen FROM near ORDER BY name";
    asked.agrees(&[(all, "A | 1 | 0 ; C | 9 | 0")]);
    asked.changes("UPDATE near SET size = 2 WHERE size = 1");
    asked.agrees(&[(all, "A | 2 | 1 ; C | 9 | 0")]);
    // The one that stays needs its ends.
    asked.change_fails("DELETE FROM item WHERE no = 1", "edge");
    asked.changes("DELETE FROM near");
    asked.agrees(&[(all, "C | 9 | 0")]);
}

#[test]
fn a_trigger_is_one_of_its_table() {
    let mut asked = there();
    asked.does(
        "CREATE TRIGGER named BEFORE UPDATE OF name ON item FOR EACH ROW \
         EXECUTE FUNCTION no_more()",
    );
    let mark = |of: &str| {
        format!("TRIGGER mark BEFORE INSERT ON {of} FOR EACH ROW EXECUTE FUNCTION marked()")
    };
    for (text, why) in [
        (
            format!("CREATE {}", mark("item")),
            "trigger \"mark\" for relation \"item\" already exists",
        ),
        (
            format!("CREATE {}", mark("nowhere")),
            "relation \"nowhere\" does not exist",
        ),
        (
            "DROP FUNCTION marked".to_owned(),
            "something that is there calls the function",
        ),
        (
            "ALTER TABLE item DROP COLUMN name".to_owned(),
            "the trigger named needs that",
        ),
    ] {
        asked.sql_fails(&text, why);
    }
    asked.does(&format!("CREATE OR REPLACE {}", mark("item")));
    asked.changes("INSERT INTO item (no, name) VALUES (1, 'a')");
    asked.changes("UPDATE item SET name = 'b'");
    asked.agrees(&[(ALL, "1 | b | 1 | 0 | 2")]);
    // One is of a function as it is by now.
    asked.does(
        "CREATE OR REPLACE FUNCTION marked() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN NEW.name := 'new'; RETURN NEW; END $$",
    );
    asked.changes("INSERT INTO item (no, name) VALUES (2, 'a')");
    asked.agrees(&[(ALL, "1 | b | 1 | 0 | 2 ; 2 | new | 1 | NULL | 2")]);
    asked.does("DROP TABLE item");
    asked.does("DROP FUNCTION marked");
}

#[test]
fn a_trigger_makes_of_a_row_what_someone_may_not_see() {
    let mut asked = there();
    asked.changes("INSERT INTO item VALUES (1, 'a', 2)");
    let of = |names: &[&str]| -> Vec<_> {
        let all = names.iter().map(|one| Extent::Property(name(one)));
        all.collect()
    };
    let mut rights = vec![Right::See];
    rights.extend(of(&["no", "size"]).into_iter().map(Right::Read));
    rights.extend(of(&["no", "size"]).into_iter().map(Right::Create));
    rights.extend(of(&["size"]).into_iter().map(Right::Update));
    let permits = rights.into_iter();
    let permits = permits.map(|right| Permit::new(Selected::Nodes(name("item")), right));
    let some: Allowed = permits.collect();
    let does = |text: &str| {
        let mut held = asked.held().clone();
        let done = held.edits_as(&some, &[Text::sql(text)], &BTreeMap::new());
        done.map(|(answers, _)| {
            let told = answers.iter().flat_map(|answer| listed(answer.rows()));
            let [now, _] = held.sql(ALL, &BTreeMap::new()).unwrap();
            (
                told.collect::<Vec<_>>().join(" ; "),
                listed(now.rows()).join(" ; "),
            )
        })
        .map_err(|error| error.to_string())
    };
    let wanted = (String::new(), "1 | A | 3 | 1 | 6".to_owned());
    assert_eq!(does("UPDATE item SET size = 3"), Ok(wanted));
    let added = (
        String::new(),
        "1 | A | 2 | 0 | 4 ; 5 | NULL | 3 | 0 | 6".to_owned(),
    );
    let add = "INSERT INTO item (no, size) VALUES (5, 3)";
    assert_eq!(does(add), Ok(added));
    // What one makes of what they do not see is not theirs to know.
    let told = does(&format!("{add} RETURNING no"));
    assert!(told.is_err(), "{told:?}");
}

#[test]
fn triggers_are_what_their_bytes_say() {
    let mut asked = there();
    asked.does(
        "CREATE TRIGGER named BEFORE UPDATE OF name ON item FOR EACH ROW \
         WHEN (new.size > 3) EXECUTE FUNCTION no_more('a', 2)",
    );
    asked.does(
        "CREATE FUNCTION after_all() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RETURN NULL; END $$",
    );
    asked.does(
        "CREATE TRIGGER after_all AFTER UPDATE ON item REFERENCING OLD TABLE AS a NEW TABLE AS b \
         FOR EACH STATEMENT EXECUTE FUNCTION after_all()",
    );
    let catalog = asked.held().catalog();
    let bytes = catalog.encode().unwrap();
    assert_eq!(Catalog::decode(&bytes).as_ref(), Ok(catalog));
    for end in 0..bytes.len() {
        assert!(Catalog::decode(&bytes[..end]).is_err(), "{end}");
    }
}
