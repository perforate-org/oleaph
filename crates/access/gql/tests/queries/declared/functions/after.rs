//! Triggers that do something once rows are written.

use std::collections::BTreeMap;

use oleaph_gql::{Allowed, Extent, Permit, Right, Selected, Text};

use crate::graph::asked::{Asked, listed};
use crate::graph::name;

/// What a table says that triggers fill, in the order in which they did.
const LOG: &str = "SELECT said FROM log ORDER BY no";

/// Two tables and one that says what happened.
fn there(more: &[&str]) -> Asked {
    let mut asked = Asked::default();
    for text in [
        "CREATE TABLE log (no BIGINT PRIMARY KEY, said TEXT)",
        "CREATE TABLE item (no INT PRIMARY KEY, size INT, parts INT DEFAULT 0)",
        "CREATE TABLE part (no INT PRIMARY KEY, size INT, \
         item INT REFERENCES item (no) ON DELETE CASCADE)",
        "CREATE FUNCTION says() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           IF TG_OP = 'INSERT' THEN \
             INSERT INTO log SELECT count(*), TG_NAME || ' + ' || NEW.no FROM log; \
           ELSIF TG_OP = 'UPDATE' THEN \
             INSERT INTO log SELECT count(*), TG_NAME || ' ' || OLD.size || ' to ' || NEW.size FROM log; \
           ELSE INSERT INTO log SELECT count(*), TG_NAME || ' - ' || OLD.no FROM log; END IF; \
           RETURN NULL; END $$",
        "CREATE FUNCTION once() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           INSERT INTO log SELECT count(*), TG_NAME || ' ' || TG_OP || ' ' || TG_LEVEL FROM log; \
           RETURN NULL; END $$",
    ]
    .iter()
    .chain(more)
    {
        asked.does(text);
    }
    asked
}

//= docs/tables.md#triggers
//# A trigger `AFTER` a statement is called once all of its rows are written, for each of them or,
//# with `FOR EACH STATEMENT`, once.
#[test]
fn triggers_are_called_once_rows_are_written() {
    let mut asked = there(&[
        "CREATE TRIGGER one AFTER INSERT OR UPDATE OR DELETE ON item \
         FOR EACH ROW EXECUTE FUNCTION says()",
        "CREATE TRIGGER all_of AFTER INSERT OR UPDATE OR DELETE ON item EXECUTE FUNCTION once()",
    ]);
    asked.changes("INSERT INTO item VALUES (1, 5), (2, 6)");
    asked.agrees(&[(LOG, "one + 1 ; one + 2 ; all_of INSERT STATEMENT")]);
    asked.changes("DELETE FROM log");
    asked.changes("UPDATE item SET size = size + 10");
    asked.agrees(&[(LOG, "one 5 to 15 ; one 6 to 16 ; all_of UPDATE STATEMENT")]);
    asked.changes("DELETE FROM log");
    asked.changes("DELETE FROM item WHERE no = 2");
    asked.changes("UPDATE item SET size = 0 WHERE no = 7");
    asked.changes("INSERT INTO item SELECT 3, 3 WHERE false");
    asked.agrees(&[(
        LOG,
        "one - 2 ; all_of DELETE STATEMENT ; all_of UPDATE STATEMENT ; all_of INSERT STATEMENT",
    )]);
}

#[test]
fn a_row_in_conflict_is_one_that_is_changed() {
    let mut asked = there(&[
        "CREATE TRIGGER one AFTER INSERT OR UPDATE ON item FOR EACH ROW EXECUTE FUNCTION says()",
        "CREATE TRIGGER two AFTER INSERT OR UPDATE ON item EXECUTE FUNCTION once()",
    ]);
    asked.changes("INSERT INTO item VALUES (1, 5)");
    asked.changes("DELETE FROM log");
    let text = "INSERT INTO item VALUES (1, 7), (2, 6) ON CONFLICT (no) DO UPDATE \
                SET size = excluded.size";
    asked.changes(text);
    asked.agrees(&[(
        LOG,
        "one + 2 ; one 5 to 7 ; two UPDATE STATEMENT ; two INSERT STATEMENT",
    )]);
    asked.changes("DELETE FROM log");
    asked.changes("INSERT INTO item VALUES (1, 7) ON CONFLICT DO NOTHING");
    asked.agrees(&[(LOG, "two INSERT STATEMENT")]);
}

//= docs/tables.md#triggers
//# `REFERENCING` names tables of all the rows as they were and as they are.
#[test]
fn a_trigger_reads_all_rows_that_were_written() {
    let mut asked = there(&[
        "CREATE FUNCTION sums() RETURNS trigger LANGUAGE plpgsql AS $$ \
         DECLARE was INT; now_is INT; BEGIN \
           SELECT sum(size) INTO was FROM o; \
           SELECT sum(size) INTO now_is FROM n; \
           INSERT INTO log SELECT 0, was || ' to ' || now_is || ' of ' || count(*) FROM item; \
           INSERT INTO log SELECT n.no, n.no || ': ' || o.size || ' ' || n.size \
             FROM n JOIN o ON o.no = n.no; \
           RETURN NULL; END $$",
        "CREATE TRIGGER sums AFTER UPDATE ON item REFERENCING OLD TABLE AS o NEW TABLE AS n \
         FOR EACH STATEMENT EXECUTE FUNCTION sums()",
    ]);
    asked.changes("INSERT INTO item VALUES (1, 5), (2, 6), (3, 7)");
    asked.changes("UPDATE item SET size = size * 2 WHERE no < 3");
    asked.agrees(&[(LOG, "11 to 22 of 3 ; 1: 5 10 ; 2: 6 12")]);
    asked.changes("DELETE FROM log");
    asked.changes("UPDATE item SET size = 1 WHERE no > 3");
    asked.agrees(&[("SELECT count(*), count(said) FROM log", "1 | 0")]);
}

//= docs/tables.md#triggers
//# What one writes has the triggers of that table called in turn, before its next statement.
#[test]
fn triggers_have_others_called() {
    let mut asked = there(&[
        "CREATE FUNCTION counts() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           UPDATE item SET parts = parts + 1 WHERE no = NEW.item; \
           INSERT INTO log SELECT count(*), 'after ' || NEW.no FROM log; \
           RETURN NEW; END $$",
        "CREATE FUNCTION parts() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           INSERT INTO log SELECT count(*), NEW.no || ' has ' || NEW.parts FROM log; \
           RETURN NEW; END $$",
        "CREATE TRIGGER counts AFTER INSERT ON part FOR EACH ROW EXECUTE FUNCTION counts()",
        "CREATE TRIGGER parts AFTER UPDATE OF parts ON item \
         FOR EACH ROW WHEN (new.parts <> old.parts) EXECUTE FUNCTION parts()",
    ]);
    asked.changes("INSERT INTO item VALUES (1, 5), (2, 6)");
    asked.changes("INSERT INTO part VALUES (1, 1, 1), (2, 1, 2), (3, 1, 1)");
    asked.agrees(&[
        (
            LOG,
            "1 has 1 ; after 1 ; 2 has 1 ; after 2 ; 1 has 2 ; after 3",
        ),
        ("SELECT no, parts FROM item ORDER BY no", "1 | 2 ; 2 | 1"),
    ]);
}

#[test]
fn rows_that_go_with_others_are_told_of_after_these() {
    let mut asked = there(&[
        "CREATE TRIGGER i AFTER DELETE ON item FOR EACH ROW EXECUTE FUNCTION says()",
        "CREATE TRIGGER p AFTER DELETE ON part FOR EACH ROW EXECUTE FUNCTION says()",
        "CREATE TRIGGER all_of AFTER DELETE ON item EXECUTE FUNCTION once()",
    ]);
    asked.changes("INSERT INTO item VALUES (1, 5), (2, 6)");
    asked.changes("INSERT INTO part VALUES (1, 1, 1), (2, 1, 2), (3, 1, 1)");
    asked.changes("DELETE FROM item WHERE no = 1");
    asked.agrees(&[(LOG, "i - 1 ; all_of DELETE STATEMENT ; p - 1 ; p - 3")]);
}

//= docs/tables.md#triggers
//# Where a trigger fails, nothing of the statement is done.
#[test]
fn a_trigger_keeps_rows_from_being_written() {
    let mut asked = there(&[
        "CREATE FUNCTION most() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           IF (SELECT sum(size) FROM item) > 10 THEN \
             RAISE EXCEPTION 'too much with %', NEW.no; END IF; \
           RETURN NULL; END $$",
        "CREATE TRIGGER most AFTER INSERT OR UPDATE ON item \
         FOR EACH ROW EXECUTE FUNCTION most()",
    ]);
    asked.changes("INSERT INTO item VALUES (1, 5), (2, 5)");
    asked.change_fails("INSERT INTO item VALUES (3, 1)", "too much with 3");
    asked.change_fails("UPDATE item SET size = 6 WHERE no = 1", "too much with 1");
    asked.agrees(&[("SELECT no, size FROM item ORDER BY no", "1 | 5 ; 2 | 5")]);
}

//= docs/tables.md#triggers
//# Triggers that have one another called without an end are stopped.
#[test]
fn triggers_without_an_end_are_stopped() {
    let mut asked = there(&[
        "CREATE FUNCTION more() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           IF NEW.no < NEW.size THEN INSERT INTO item VALUES (NEW.no + 1, NEW.size); END IF; \
           RETURN NULL; END $$",
        "CREATE TRIGGER more AFTER INSERT ON item FOR EACH ROW EXECUTE FUNCTION more()",
    ]);
    asked.changes("INSERT INTO item VALUES (1, 50)");
    asked.agrees(&[("SELECT count(*), max(no) FROM item", "50 | 50")]);
    asked.changes("DELETE FROM item");
    asked.change_fails("INSERT INTO item VALUES (1, 100000)", "stack depth");
}

//= docs/tables.md#triggers
//# `RETURNING` has the rows as the statement wrote them.
#[test]
fn what_a_statement_returns_is_what_it_wrote() {
    let mut asked = there(&[
        "CREATE FUNCTION grows() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           UPDATE item SET size = size + 1 WHERE no = NEW.no; RETURN NULL; END $$",
        "CREATE TRIGGER grows AFTER INSERT ON item FOR EACH ROW EXECUTE FUNCTION grows()",
    ]);
    let told = asked.returned("INSERT INTO item VALUES (1, 5), (2, 6) RETURNING no, size");
    assert_eq!(listed(&told), ["1 | 5", "2 | 6"]);
    asked.agrees(&[("SELECT no, size FROM item ORDER BY no", "1 | 6 ; 2 | 7")]);
}

#[test]
fn a_step_goes_by_what_the_one_before_found() {
    let mut asked = there(&[
        "CREATE FUNCTION looks() RETURNS trigger LANGUAGE plpgsql AS $$ \
         DECLARE big INT; BEGIN \
           SELECT size INTO big FROM item WHERE no = NEW.item; \
           IF NOT FOUND THEN INSERT INTO log SELECT count(*), 'none for ' || NEW.no FROM log; \
           ELSIF big > 5 THEN DELETE FROM part WHERE no = NEW.no; \
           ELSE UPDATE part SET size = big WHERE no = NEW.no; END IF; \
           RETURN NULL; END $$",
        "CREATE TRIGGER looks AFTER INSERT ON part FOR EACH ROW EXECUTE FUNCTION looks()",
    ]);
    asked.changes("INSERT INTO item VALUES (1, 5), (2, 6)");
    asked.changes("INSERT INTO part VALUES (1, 1, 1), (2, 1, 2), (3, 1, NULL)");
    asked.agrees(&[
        (LOG, "none for 3"),
        ("SELECT no, size FROM part ORDER BY no", "1 | 5 ; 3 | 1"),
    ]);
}

#[test]
fn gql_has_them_called_too() {
    let mut asked = there(&[
        "CREATE TRIGGER one AFTER INSERT OR UPDATE OR DELETE ON item \
         FOR EACH ROW EXECUTE FUNCTION says()",
    ]);
    asked.writes("INSERT (:item {no: 1, size: 2}), (:item {no: 2, size: 3})");
    asked.writes("MATCH (i:item {no: 1}) SET i.size = 9");
    asked.writes("MATCH (i:item {no: 2}) DETACH DELETE i");
    asked.agrees(&[(LOG, "one + 1 ; one + 2 ; one 2 to 9 ; one - 2")]);
}

//= docs/tables.md#triggers
//# A trigger does what it does for whoever wrote the rows, who has to be allowed that as well.
#[test]
fn a_trigger_does_what_someone_may_do() {
    let mut asked = there(&[
        "CREATE FUNCTION sums() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           UPDATE item SET parts = parts + 1 WHERE no = NEW.item; RETURN NULL; END $$",
        "CREATE TRIGGER sums AFTER INSERT ON part FOR EACH ROW EXECUTE FUNCTION sums()",
    ]);
    asked.changes("INSERT INTO item VALUES (1, 5)");
    let does = |more: &[(&str, Right)]| {
        let on = |label: &str, right| Permit::new(Selected::Nodes(name(label)), right);
        let all = |made: fn(Extent) -> Right| made(Extent::All);
        let first = [
            on("part", Right::See),
            on("part", all(Right::Read)),
            on("part", all(Right::Create)),
            on("item", Right::See),
            on("item", all(Right::Read)),
        ];
        let more = more.iter().map(|(label, right)| on(label, right.clone()));
        let some: Allowed = first.into_iter().chain(more).collect();
        let mut held = asked.held().clone();
        let text = Text::sql("INSERT INTO part VALUES (1, 1, 1)");
        let done = held.edits_as(&some, &[text], &BTreeMap::new());
        done.map(|_| {
            let [now, _] = held
                .sql("SELECT parts FROM item", &BTreeMap::new())
                .unwrap();
            listed(now.rows()).join(" ; ")
        })
        .map_err(|error| error.to_string())
    };
    let may = [("item", Right::Update(Extent::Property(name("parts"))))];
    assert_eq!(does(&may), Ok("1".to_owned()));
    for more in [
        &[("item", Right::Update(Extent::Property(name("size"))))][..],
        &[],
    ] {
        let not = does(more);
        assert!(not.is_err(), "{more:?}: {not:?}");
    }
}

/// What a trigger says of what someone does not see is not done without a word.
#[test]
fn a_trigger_goes_by_nothing_that_someone_does_not_see() {
    let mut asked = there(&[
        "CREATE FUNCTION sums() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           INSERT INTO log SELECT count(*), 'of ' || NEW.item FROM log \
             WHERE EXISTS (SELECT 1 FROM item WHERE size > 3); RETURN NULL; END $$",
        "CREATE TRIGGER sums AFTER INSERT ON part FOR EACH ROW EXECUTE FUNCTION sums()",
    ]);
    asked.changes("INSERT INTO item VALUES (1, 5)");
    let does = |sees: &[&str]| {
        let on = |label: &str, right| Permit::new(Selected::Nodes(name(label)), right);
        let may = ["part", "log"].into_iter().flat_map(|label| {
            [
                on(label, Right::See),
                on(label, Right::Read(Extent::All)),
                on(label, Right::Create(Extent::All)),
            ]
        });
        let sees = sees
            .iter()
            .flat_map(|label| [on(label, Right::See), on(label, Right::Read(Extent::All))]);
        let some: Allowed = may.chain(sees).collect();
        let text = Text::sql("INSERT INTO part VALUES (1, 1, 1)");
        let mut held = asked.held().clone();
        let done = held.edits_as(&some, &[text], &BTreeMap::new());
        done.map(|_| ()).map_err(|error| error.to_string())
    };
    assert_eq!(does(&["item"]), Ok(()));
    let not = does(&[]);
    assert!(not.is_err(), "{not:?}");
}

/// No row of a statement holds all of the others.
#[test]
fn a_trigger_may_sum_up_the_many_rows_of_a_statement() {
    let mut asked = there(&[
        "CREATE FUNCTION sums() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
           UPDATE item SET parts = parts + made.n, size = size + made.s \
             FROM (SELECT item, count(*) AS n, sum(size) AS s FROM added GROUP BY item) AS made \
             WHERE no = made.item; RETURN NULL; END $$",
        "CREATE TRIGGER sums AFTER INSERT ON part REFERENCING NEW TABLE AS added \
         FOR EACH STATEMENT EXECUTE FUNCTION sums()",
    ]);
    asked.changes("INSERT INTO item SELECT g, 0 FROM generate_series(1, 3) g");
    asked.changes("INSERT INTO part SELECT g, 2, g % 3 + 1 FROM generate_series(1, 3000) g");
    asked.agrees(&[(
        "SELECT no, size, parts FROM item ORDER BY no",
        "1 | 2000 | 1000 ; 2 | 2000 | 1000 ; 3 | 2000 | 1000",
    )]);
}
