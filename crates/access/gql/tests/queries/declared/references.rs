//! Tables whose rows name rows of others.

use oleaph_gql::{Phase, Purpose, Value};

use crate::graph::asked::Asked;

const TEAM: &str = "CREATE TABLE team (id INTEGER PRIMARY KEY, code TEXT UNIQUE, says TEXT)";
const GONE: &str = "that is not there";
const NAMED: &str = "name this one by";

/// A team or two, and people in them who name them as `said`.
fn people(said: &str) -> Asked {
    let mut asked = Asked::default();
    asked.does(TEAM);
    asked.does(&format!(
        "CREATE TABLE person (id INTEGER PRIMARY KEY, team INTEGER DEFAULT 2 {said})"
    ));
    asked.changes("INSERT INTO team VALUES (1, 'a', 'x'), (2, 'b', 'x')");
    asked.changes("INSERT INTO person VALUES (10, 1), (11, 1), (12, 2), (13, NULL)");
    asked
}

/// What each person names.
fn teams(asked: &Asked) -> Vec<(i128, Option<i128>)> {
    let rows = asked.sql("SELECT id, team FROM person ORDER BY id");
    let rows = rows.iter();
    let rows = rows.map(|row| (row[0].as_i128().unwrap(), row[1].as_i128()));
    rows.collect()
}

/// The indexes that are there, and whether someone asked for each.
fn indexes(asked: &Asked) -> Vec<(String, Purpose)> {
    let indexes = asked.held().catalog().indexes().iter();
    let indexes = indexes.map(|(_, index)| {
        assert_eq!(index.phase(), Phase::Ready, "{}", index.name());
        (index.name().as_str().to_owned(), index.purpose())
    });
    indexes.collect()
}

//= docs/tables.md#keys-and-references
//# allow only values that the other table has
#[test]
fn a_row_names_only_what_is_there() {
    let mut asked = people("REFERENCES team");
    asked.change_fails("INSERT INTO person VALUES (14, 3)", GONE);
    asked.change_fails("UPDATE person SET team = 3 WHERE id = 10", GONE);
    asked.gql_fails("INSERT (:person {id: 14, team: 3})", GONE);
    asked.change_fails("DELETE FROM team WHERE id = 2", NAMED);
    asked.change_fails("UPDATE team SET id = 3 WHERE id = 2", NAMED);
    asked.gql_fails("MATCH (t:team {id: 2}) REMOVE t:team", NAMED);
    // Nobody names these columns.
    asked.changes("UPDATE team SET says = 'y', code = 'c' WHERE id = 2");
    asked.changes("UPDATE team SET id = 2 WHERE id = 2");
    asked.changes("DELETE FROM person WHERE team = 2");
    asked.changes("DELETE FROM team WHERE id = 2");
    assert_eq!(teams(&asked), [(10, Some(1)), (11, Some(1)), (13, None)]);
}

//= docs/tables.md#keys-and-references
//# The check comes at the end of the statement, or of the transaction with
//# `DEFERRABLE INITIALLY DEFERRED`.
#[test]
fn a_statement_is_looked_at_as_a_whole() {
    let mut asked = people("REFERENCES team");
    asked.does("CREATE TABLE node (id INTEGER PRIMARY KEY, up INTEGER REFERENCES node)");
    asked.changes("INSERT INTO node VALUES (1, 2), (2, 3), (3, 3)");
    asked.change_fails("INSERT INTO node VALUES (4, 5)", GONE);
    asked.change_fails("DELETE FROM node WHERE id = 2", NAMED);
    asked.changes("DELETE FROM node WHERE id < 3");
    asked.changes("DELETE FROM node");
    // Another takes the place of the one that is named.
    asked.changes("UPDATE team SET id = 3 - id");
    assert_eq!(teams(&asked).len(), 4);
}

#[test]
fn rows_go_with_what_they_name() {
    let mut asked = people("REFERENCES team ON DELETE CASCADE");
    asked.does(
        "CREATE TABLE pet (id INTEGER PRIMARY KEY, \
         owner INTEGER REFERENCES person (id) ON DELETE CASCADE)",
    );
    asked.changes("INSERT INTO pet VALUES (1, 10), (2, 12), (3, NULL)");
    asked.change_fails("UPDATE team SET id = 5 WHERE id = 1", NAMED);
    asked.changes("DELETE FROM team WHERE id = 1");
    assert_eq!(teams(&asked), [(12, Some(2)), (13, None)]);
    assert_eq!(asked.sql("SELECT id FROM pet").len(), 2);
    // Round and round.
    asked.does(
        "CREATE TABLE ring (id INTEGER PRIMARY KEY, \
         next INTEGER REFERENCES ring ON DELETE CASCADE)",
    );
    asked.changes("INSERT INTO ring VALUES (1, 2), (2, 3), (3, 1), (4, 4)");
    asked.changes("DELETE FROM ring WHERE id = 2");
    assert_eq!(asked.sql("SELECT id FROM ring").len(), 1);
}

#[test]
fn rows_follow_what_they_name() {
    let mut asked = people("REFERENCES team ON UPDATE CASCADE");
    asked.changes("UPDATE team SET id = id + 1");
    let moved = [(10, Some(2)), (11, Some(2)), (12, Some(3)), (13, None)];
    assert_eq!(teams(&asked), moved);
    asked.change_fails("DELETE FROM team WHERE id = 2", NAMED);
}

#[test]
fn rows_let_go_of_what_is_no_more() {
    let mut asked = people("REFERENCES team ON DELETE SET NULL ON UPDATE SET NULL");
    asked.changes("DELETE FROM team WHERE id = 1");
    assert_eq!(teams(&asked)[..2], [(10, None), (11, None)]);
    asked.changes("UPDATE team SET id = 4 WHERE id = 2");
    assert_eq!(teams(&asked)[2], (12, None));
}

#[test]
fn rows_name_what_they_name_by_default_instead() {
    let mut asked = people("REFERENCES team ON DELETE SET DEFAULT ON UPDATE SET DEFAULT");
    asked.changes("UPDATE team SET id = 5 WHERE id = 1");
    assert_eq!(teams(&asked)[..2], [(10, Some(2)), (11, Some(2))]);
    // The default is not there either then.
    asked.change_fails("DELETE FROM team WHERE id = 2", NAMED);
}

#[test]
fn some_are_not_let_go_even_when_all_would_be_well() {
    let swapped = "UPDATE team SET id = 3 - id";
    let mut asked = people("REFERENCES team ON UPDATE RESTRICT ON DELETE RESTRICT");
    asked.change_fails(swapped, NAMED);
    asked.change_fails("DELETE FROM team WHERE id = 1", NAMED);
    asked.changes("DELETE FROM person");
    asked.changes(swapped);
    asked.changes("DELETE FROM team");
}

//= docs/tables.md#keys-and-references
//# The check comes at the end of the statement, or of the transaction with
//# `DEFERRABLE INITIALLY DEFERRED`.
#[test]
fn some_wait_until_all_is_over() {
    for (said, waits) in [
        ("REFERENCES team", false),
        ("REFERENCES team DEFERRABLE", false),
        ("REFERENCES team DEFERRABLE INITIALLY DEFERRED", true),
    ] {
        let mut asked = people(said);
        for edits in [
            [
                "INSERT INTO person VALUES (20, 9)",
                "INSERT INTO team VALUES (9, 'z', 'z')",
            ],
            [
                "DELETE FROM team WHERE id = 2",
                "INSERT INTO team VALUES (2, 'q', 'z')",
            ],
        ] {
            assert_eq!(asked.all(&edits).is_ok(), waits, "{said}");
        }
        asked.change_fails("INSERT INTO person VALUES (21, 99)", GONE);
        asked.change_fails("DELETE FROM team WHERE id = 1", NAMED);
    }
}

#[test]
fn a_key_of_more_columns_is_named_whole() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE line (book INTEGER, nth INTEGER, PRIMARY KEY (book, nth))");
    asked.does(
        "CREATE TABLE note (id INTEGER PRIMARY KEY, n INTEGER, b INTEGER, \
         CONSTRAINT at FOREIGN KEY (n, b) REFERENCES line (nth, book) ON UPDATE CASCADE)",
    );
    asked.changes("INSERT INTO line VALUES (1, 2), (3, 4)");
    asked.changes("INSERT INTO note VALUES (1, 2, 1), (2, NULL, 7), (3, 4, 3)");
    asked.change_fails("INSERT INTO note VALUES (4, 1, 2)", "by at that");
    asked.changes("UPDATE line SET book = 9 WHERE nth = 2");
    let rows = asked.sql("SELECT n, b FROM note WHERE id = 1");
    let row: Vec<_> = rows[0].iter().map(Value::as_i128).collect();
    assert_eq!(row, [Some(2), Some(9)]);
}

#[test]
fn what_is_named_has_to_be_a_key() {
    let mut asked = people("REFERENCES team");
    // A label that is no table is not named.
    asked.writes("INSERT (:other {id: 3, team: 3})");
    asked.gql_fails("MATCH (o:other {id: 3}) SET o:person", GONE);
    for (said, why) in [
        ("team INTEGER REFERENCES nothing", "nothing"),
        ("team INTEGER REFERENCES other", "other"),
        (
            "team SERIAL REFERENCES team ON DELETE SET DEFAULT",
            "another each time",
        ),
        ("team TEXT REFERENCES team (says)", "bad_team_fkey"),
        ("team TEXT REFERENCES team (id)", "another type"),
        ("team INTEGER REFERENCES team (nil)", "nil"),
        ("team INTEGER, FOREIGN KEY (tem) REFERENCES team", "tem"),
        (
            "a INTEGER, b INTEGER, FOREIGN KEY (a, b) REFERENCES team",
            "more or fewer",
        ),
    ] {
        asked.sql_fails(&format!("CREATE TABLE bad ({said})"), why);
    }
    // What is computed is written by nothing else.
    for action in [
        "DELETE SET NULL",
        "UPDATE SET NULL",
        "UPDATE CASCADE",
        "DELETE SET DEFAULT",
    ] {
        let sql = format!(
            "CREATE TABLE bad (a INTEGER, b INTEGER GENERATED ALWAYS AS (a + 1) STORED \
             REFERENCES team ON {action})"
        );
        asked.sql_fails(&sql, "a column that is computed");
    }
    asked.does("CREATE TABLE good (team TEXT REFERENCES team (code), age BIGINT REFERENCES team)");
    asked.changes("INSERT INTO good VALUES ('a', 1)");
    asked.change_fails("INSERT INTO good VALUES ('c', 1)", "good_team_fkey");
    asked.change_fails("INSERT INTO good VALUES ('a', 3)", "good_age_fkey");
}

#[test]
fn a_reference_comes_and_goes() {
    let mut asked = people("");
    let refer = "ALTER TABLE person ADD CONSTRAINT own FOREIGN KEY (team) REFERENCES team";
    asked.changes("INSERT INTO person VALUES (14, 3)");
    asked.sql_fails(refer, GONE);
    asked.changes("INSERT INTO person VALUES (15, 4)");
    asked.changes("DELETE FROM person WHERE team > 2");
    asked.does(refer);
    asked.sql_fails(refer, "own");
    // Nor is it called as a key is.
    asked.sql_fails(&refer.replace("own", "person_pkey"), "person_pkey");
    asked.change_fails("INSERT INTO person VALUES (14, 3)", "by own that");

    // What it needs stays.
    asked.sql_fails("ALTER TABLE team DROP CONSTRAINT team_pkey", "own");
    asked.sql_fails("ALTER TABLE team DROP COLUMN id", "own");
    asked.does("ALTER TABLE team DROP COLUMN code");
    asked.changes("DELETE FROM person");
    asked.changes("DELETE FROM team");
    asked.sql_fails("DROP TABLE team", "own");
    asked.does("ALTER TABLE person DROP CONSTRAINT own");
    asked.changes("INSERT INTO person VALUES (14, 3)");
    asked.does("DROP TABLE team");
}

#[test]
fn a_reference_goes_with_what_it_needs_when_told_so() {
    for text in [
        "ALTER TABLE team DROP CONSTRAINT team_pkey CASCADE",
        "ALTER TABLE team DROP COLUMN id CASCADE",
        "DROP TABLE team CASCADE",
    ] {
        let mut asked = people("REFERENCES team");
        asked.changes("DELETE FROM person");
        asked.changes("DELETE FROM team");
        asked.does(text);
        asked.changes("INSERT INTO person VALUES (14, 3)");
        let made = indexes(&asked).into_iter().map(|(_, purpose)| purpose);
        assert_eq!(made.filter(|made| *made == Purpose::Referring).count(), 0);
    }
}

#[test]
fn a_column_comes_with_a_reference() {
    let mut asked = people("");
    asked.does("ALTER TABLE person ADD COLUMN second INTEGER REFERENCES team");
    asked.change_fails(
        "UPDATE person SET second = 7 WHERE id = 10",
        "person_second_fkey",
    );
    asked.changes("UPDATE person SET second = 1 WHERE id = 10");
    asked.change_fails("DELETE FROM team WHERE id = 1", NAMED);
    asked.sql_fails(
        "ALTER TABLE person ADD COLUMN third INTEGER DEFAULT 7 REFERENCES team",
        GONE,
    );
    asked.does("ALTER TABLE person DROP COLUMN second");
    asked.changes("DELETE FROM team WHERE id = 1");
}

#[test]
fn an_index_finds_who_names_what() {
    let is = |asked: &Asked, last: &[(&str, Purpose)]| {
        let made = indexes(asked);
        let last: Vec<_> = last
            .iter()
            .map(|(name, purpose)| ((*name).to_owned(), *purpose))
            .collect();
        assert_eq!(made[3..], last);
    };
    let mut asked = people("REFERENCES team");
    let own = ("person_team_fkey", Purpose::Referring);
    is(&asked, &[own]);
    asked.sql_fails("DROP INDEX person_team_fkey", "person_team_fkey");
    // Whoever asks for the same gets that one.
    asked.does("CREATE INDEX by_team ON person (team)");
    is(&asked, &[("by_team", Purpose::Asked)]);
    asked.does("DROP INDEX by_team");
    is(&asked, &[own]);
    // One of more columns does as well.
    asked.does("CREATE INDEX wide ON person (team, id)");
    is(&asked, &[("wide", Purpose::Asked)]);
    asked.change_fails("DELETE FROM team WHERE id = 2", NAMED);
    asked.does("DROP INDEX wide");
    is(&asked, &[own]);
    asked.change_fails("DELETE FROM team WHERE id = 2", NAMED);
    asked.does("ALTER TABLE person DROP CONSTRAINT person_team_fkey");
    is(&asked, &[]);
}

#[test]
fn numbers_of_other_types_are_the_same() {
    let mut asked = Asked::default();
    asked.does("CREATE TABLE one (id NUMERIC(10, 2) PRIMARY KEY)");
    asked.does("CREATE TABLE two (one INTEGER REFERENCES one ON DELETE CASCADE)");
    asked.changes("INSERT INTO one VALUES (1.00), (2.50)");
    asked.changes("INSERT INTO two VALUES (1)");
    asked.change_fails("INSERT INTO two VALUES (2)", GONE);
    asked.changes("DELETE FROM one WHERE id = 1");
    assert!(asked.sql("SELECT one FROM two").is_empty());
}

#[test]
fn what_a_row_names_is_looked_for_by_an_index() {
    let mut asked = people("REFERENCES team");
    let scans = asked.held().scans();
    asked.changes("INSERT INTO person VALUES (14, 2)");
    asked.change_fails("INSERT INTO person VALUES (15, 3)", GONE);
    assert_eq!(asked.held().scans(), scans);
    // Without one, they are all looked at.
    let catalog = asked.held().catalog();
    let key = catalog.index_called(&"team_pkey".parse().unwrap(), None);
    let catalog = catalog.advance(key.unwrap(), Phase::Leaving).unwrap();
    let mut unkeyed = asked.with(|held| held.by(catalog));
    unkeyed.change_fails("INSERT INTO person VALUES (15, 3)", GONE);
    unkeyed.changes("INSERT INTO person VALUES (15, 1)");
    assert!(unkeyed.held().scans() > scans);
}

#[test]
fn rows_that_were_written_go_with_those_that_were_not() {
    let mut asked = people("REFERENCES team ON DELETE CASCADE");
    asked.together(&[
        "INSERT INTO person VALUES (14, 2)",
        "DELETE FROM team WHERE id = 2",
    ]);
    assert_eq!(teams(&asked), [(10, Some(1)), (11, Some(1)), (13, None)]);
}

#[test]
fn a_reference_binds_what_is_written_and_later_all() {
    let mut asked = people("");
    asked.changes("INSERT INTO person VALUES (14, 3)");
    let refer = "ALTER TABLE person ADD CONSTRAINT own FOREIGN KEY (team) REFERENCES team \
                 ON DELETE CASCADE NOT VALID";
    asked.does(refer);
    asked.change_fails("INSERT INTO person VALUES (15, 3)", "by own that");
    // What names nothing that is there stays, until it is to name another.
    asked.changes("UPDATE person SET id = 16 WHERE id = 14");
    asked.change_fails("UPDATE person SET team = 4 WHERE id = 16", "by own that");
    let all = "ALTER TABLE person VALIDATE CONSTRAINT own";
    asked.sql_fails(all, GONE);
    asked.change_fails("INSERT INTO person VALUES (15, 3)", "by own that");
    asked.changes("INSERT INTO team (id) VALUES (3)");
    asked.does(all);
    asked.changes("DELETE FROM team WHERE id = 3");
    assert!(asked.sql("SELECT id FROM person WHERE team = 3").is_empty());
}
