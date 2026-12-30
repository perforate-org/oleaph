//! What is said of what is declared, and who hears of it.

use oleaph_gql::{Allowed, Catalog, Extent, Name, Permit, Right, Selected, Subject, View};

use crate::graph::asked::Asked;

/// All that is said, in the order of the texts.
fn said(catalog: &Catalog) -> Vec<&str> {
    let mut texts: Vec<_> = catalog.comments().map(|(_, text)| text).collect();
    texts.sort_unstable();
    texts
}

/// Something of each kind that a comment may be on, with one.
fn there() -> Asked {
    let mut asked = Asked::default();
    for statement in [
        "CREATE TYPE mood AS ENUM ('sad', 'ok')",
        "CREATE TABLE person (id INT PRIMARY KEY, age INT, m mood, \
         CONSTRAINT grown CHECK (age > 17))",
        "CREATE TABLE pet (id INT PRIMARY KEY, \
         owner INT CONSTRAINT owned REFERENCES person)",
        "CREATE INDEX by_age ON person (age)",
        "CREATE SEQUENCE s",
        "CREATE VIEW old AS SELECT id FROM person WHERE age > 64",
        "COMMENT ON TABLE person IS 'a table'",
        "COMMENT ON COLUMN person.age IS 'a column'",
        "COMMENT ON CONSTRAINT grown ON person IS 'a condition'",
        "COMMENT ON CONSTRAINT person_pkey ON person IS 'a key'",
        "COMMENT ON CONSTRAINT owned ON pet IS 'a reference'",
        "COMMENT ON INDEX by_age IS 'an index'",
        "COMMENT ON SEQUENCE s IS 'a sequence'",
        "COMMENT ON VIEW old IS 'a view'",
        "COMMENT ON TYPE mood IS 'a type'",
    ] {
        asked.does(statement);
    }
    asked
}

const ALL: [&str; 9] = [
    "a column",
    "a condition",
    "a key",
    "a reference",
    "a sequence",
    "a table",
    "a type",
    "a view",
    "an index",
];

#[test]
fn what_is_said_goes_with_what_it_is_of() {
    let mut asked = there();
    assert_eq!(said(asked.held().catalog()), ALL);
    let mut left = ALL.to_vec();
    for (statement, of) in [
        ("DROP INDEX by_age", "an index"),
        ("DROP SEQUENCE s", "a sequence"),
        ("DROP VIEW old", "a view"),
        ("ALTER TABLE person DROP CONSTRAINT grown", "a condition"),
        ("ALTER TABLE pet DROP CONSTRAINT owned", "a reference"),
        ("ALTER TABLE person DROP COLUMN age", "a column"),
        ("ALTER TABLE person DROP COLUMN m", ""),
        ("DROP TYPE mood", "a type"),
        ("DROP TABLE pet", ""),
        ("COMMENT ON TABLE person IS NULL", "a table"),
        ("DROP TABLE person", "a key"),
    ] {
        asked.does(statement);
        left.retain(|text| *text != of);
        assert_eq!(said(asked.held().catalog()), left, "{statement}");
    }
}

#[test]
fn each_comment_makes_another_catalog_unless_it_says_the_same() {
    let asked = there();
    let catalog = asked.held().catalog();
    let mood = Subject::Type(Name::new("mood").unwrap());
    let next = catalog.remark(&mood, Some("how one is")).unwrap();
    assert_eq!(next.version(), catalog.version().checked_add(1).unwrap());
    let same = catalog.remark(&mood, Some("a type")).unwrap();
    assert_eq!(&same, catalog);
}

#[test]
fn nothing_is_said_of_what_is_not_there() {
    let mut asked = there();
    for (on, why) in [
        ("TABLE none", "none"),
        ("COLUMN person.none", "none"),
        ("CONSTRAINT owned ON person", "owned"),
        ("INDEX none", "none"),
        ("SEQUENCE none", "none"),
        ("VIEW none", "none"),
        ("TYPE none", "none"),
    ] {
        asked.sql_fails(&format!("COMMENT ON {on} IS 'x'"), why);
    }
    let catalog = asked.held().catalog();
    let (person, _) = catalog.standing().next().unwrap();
    let none = Name::new("none").unwrap();
    for subject in [
        Subject::Rule(person, none.clone()),
        Subject::Sequence(none.clone()),
        Subject::View(none.clone()),
        Subject::Type(none),
    ] {
        assert!(
            catalog.remark(&subject, Some("x")).is_err(),
            "{subject:?} is not there"
        );
    }
}

#[test]
fn a_type_keeps_what_is_said_of_it_by_another_name() {
    let mut asked = there();
    asked.does("ALTER TYPE mood RENAME TO feeling");
    let feeling = Subject::Type(Name::new("feeling").unwrap());
    let mut all = asked.held().catalog().comments();
    assert!(all.any(|told| told == (&feeling, "a type")));
}

//= docs/tables.md#views
//# To whoever may not see one of the tables or columns that it reads, the
//# view itself is not there.
#[test]
fn views_and_types_are_told_to_whoever_sees_what_they_are_of() {
    let mut asked = there();
    asked.does("CREATE TYPE free AS ENUM ()");
    let catalog = asked.held().catalog();
    let person = || Selected::Nodes(Name::new("person").unwrap());
    let seen = |columns: &[&str]| {
        let columns = columns.iter().map(|column| {
            let column = Extent::Property(Name::new(column).unwrap());
            Permit::new(person(), Right::Read(column))
        });
        let table = std::iter::once(Permit::new(person(), Right::See));
        let allowed: Allowed = table.chain(columns).collect();
        let view = View::new(&allowed, catalog);
        let seen = view.catalog();
        let types = seen.types().map(|(name, _)| name.to_string());
        let views = seen.views().map(|(name, _)| name.to_string());
        let names: Vec<_> = types.chain(views).collect();
        (names, said(seen).join(", "))
    };
    let told = |names: &[&str], said: &str| {
        let names = names.iter().map(|name| (*name).to_owned());
        (names.collect::<Vec<_>>(), said.to_owned())
    };
    assert_eq!(seen(&["id"]), told(&["free"], "a key, a table"));
    assert_eq!(
        seen(&["id", "m"]),
        told(&["free", "mood"], "a key, a table, a type")
    );
    assert_eq!(
        seen(&["id", "age"]),
        told(
            &["free", "old"],
            "a column, a condition, a key, a table, a view, an index"
        )
    );
}

#[test]
fn what_is_said_of_a_schema_goes_with_that_one() {
    let mut asked = Asked::default();
    for statement in [
        "CREATE SCHEMA shop",
        "CREATE SCHEMA back",
        "COMMENT ON SCHEMA public IS 'of all'",
        "COMMENT ON SCHEMA shop IS 'of one'",
        "CREATE TABLE t (id INT PRIMARY KEY)",
    ] {
        asked.does(statement);
    }
    assert_eq!(said(asked.held().catalog()), ["of all", "of one"]);
    asked.sql_fails("COMMENT ON SCHEMA none IS 'x'", "none");
    asked.does("DROP SCHEMA back");
    assert_eq!(said(asked.held().catalog()), ["of all", "of one"]);
    asked.does("DROP SCHEMA shop");
    assert_eq!(said(asked.held().catalog()), ["of all"]);
}
