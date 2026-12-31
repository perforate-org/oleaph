//! Sequences as the catalog has them, and what goes with which.

use std::collections::BTreeMap;

use oleaph_data::PropertyId;
use oleaph_gql::{
    Catalog, Definition, Edit, Memory, Name, Pace, Parsed, Recalled, Rows, Sequence, Table,
    TableChange, Text, Undeclared, Unfit, Whose,
};

use crate::graph::asked::{Asked, listed};
use crate::graph::name;

const NOT_THERE: &str = "a sequence or the column that it goes with is not there any more";

fn having(texts: &[&str]) -> Asked {
    let mut asked = Asked::default();
    for text in texts {
        asked.does(text);
    }
    asked
}

/// The names of the sequences that are there by themselves.
fn separate(asked: &Asked) -> Vec<String> {
    let all = asked.held().catalog().separate();
    all.map(|(name, _)| name.to_string()).collect()
}

/// The table called `named` of `catalog`, and its column called `column`.
fn found(catalog: &Catalog, named: &str, column: &str) -> (Rows, Table, PropertyId) {
    let mut all = catalog.standing();
    let (rows, table) = all
        .find(|(rows, _)| catalog.called(*rows) == name(named))
        .unwrap();
    let property = catalog.property(&name(column)).unwrap();
    (rows, table.clone(), property)
}

/// The table that `text` makes.
fn made(catalog: &Catalog, text: &str) -> Table {
    let definition = defined(catalog, text);
    let piece = definition.pieces().next().unwrap();
    match piece.change(catalog) {
        Ok(TableChange::Make(_, table, _)) => table,
        other => panic!("{text}: {other:?}"),
    }
}

/// What `text` defines.
fn defined(catalog: &Catalog, text: &str) -> Definition {
    match Parsed::of(&Text::sql(text)) {
        Err(Unfit::Defining(defining)) => Definition::of(&defining, catalog).unwrap(),
        other => panic!("{text}: {other:?}"),
    }
}

fn sequence(catalog: &Catalog, named: &str) -> Sequence {
    catalog.sequence(named).unwrap()
}

#[test]
fn a_catalog_with_sequences_comes_back_as_it_was() {
    let asked = having(&[
        "CREATE SEQUENCE s START 5 INCREMENT BY -2 MINVALUE -7 MAXVALUE 9",
        "CREATE TABLE t (id SERIAL, no BIGINT DEFAULT nextval('s'), \
         al INTEGER GENERATED ALWAYS AS IDENTITY)",
        "CREATE SEQUENCE own OWNED BY t.no",
    ]);
    let catalog = asked.held().catalog();
    let bytes = catalog.encode().unwrap();
    assert_eq!(Catalog::decode(&bytes).as_ref(), Ok(catalog));
}

#[test]
fn a_sequence_is_called_as_it_was_made_or_after_its_column() {
    let asked = having(&["CREATE TABLE t (id SERIAL, a TEXT)"]);
    let before = asked.held().catalog().clone();
    let mut asked = asked;
    asked.does("CREATE SEQUENCE S");
    asked.does("CREATE SEQUENCE r");
    let catalog = asked.held().catalog();
    assert!(catalog.version() > before.version());
    let [own, itself] = ["T_ID_seq", "S"].map(|named| sequence(catalog, named));
    for (one, called) in [(own, "t_id_seq"), (itself, "s")] {
        assert_eq!(catalog.sequence_called(one).map(Name::as_str), Some(called));
    }
    assert_eq!(before.sequence_called(itself), None);
    let new: Vec<_> = catalog.sequences_without(&before).collect();
    assert_eq!(new, ["r", "s"].map(|named| sequence(catalog, named)));
    // What is kept of one that is there by itself, ends with it.
    assert!(itself.is_kept() && !own.is_kept());
    assert_eq!(own.version(), None);
    assert_eq!(itself.version(), before.version().checked_add(1));
}

#[test]
fn nothing_else_is_called_as_a_sequence_is() {
    let mut asked = having(&["CREATE SEQUENCE s", "CREATE SEQUENCE t_id_seq"]);
    let taken = "there is a sequence called";
    asked.sql_fails("CREATE TABLE S (a TEXT)", &format!("{taken} s"));
    asked.sql_fails(
        "CREATE TABLE t (id INTEGER GENERATED ALWAYS AS IDENTITY (SEQUENCE NAME s))",
        &format!("{taken} s"),
    );
    // One that nobody named gets a name that is free.
    asked.does("CREATE TABLE t (id SERIAL)");
    asked.sql_fails("CREATE SEQUENCE t_id_seq1", &format!("{taken} t_id_seq1"));
    asked.sql_fails("CREATE SEQUENCE T", "there is a table called t");
    asked.sql_fails("CREATE SEQUENCE S", "there is a sequence called s");
}

#[test]
fn a_sequence_stays_as_long_as_a_column_counts_by_it() {
    let mut asked = having(&[
        "CREATE SEQUENCE s",
        "CREATE SEQUENCE r",
        "CREATE TABLE t (id BIGINT DEFAULT nextval('s'), a TEXT)",
    ]);
    asked.changes("INSERT INTO t (a) VALUES ('x'), ('y')");
    let ids = asked.sql("SELECT id FROM t ORDER BY id");
    assert_eq!(listed(&ids), ["1", "2"]);
    asked.sql_fails(
        "DROP SEQUENCE S",
        "the default of a column needs the sequence s",
    );
    asked.does("DROP SEQUENCE r");
    assert_eq!(separate(&asked), ["s"]);
    // The one that a column has of its own is told to it once more.
    asked.does("CREATE TABLE own (id SERIAL, no BIGINT DEFAULT 5)");
    asked.does("ALTER TABLE own ALTER COLUMN id SET DEFAULT nextval('own_id_seq')");
    asked.does("ALTER TABLE own ALTER COLUMN no SET DEFAULT nextval('own_id_seq')");
    asked.changes("INSERT INTO own DEFAULT VALUES");
    assert_eq!(listed(&asked.sql("SELECT id, no FROM own")), ["1 | 2"]);
    asked.sql_fails(
        "ALTER TABLE own ALTER COLUMN no SET DEFAULT nextval('none')",
        "there is no sequence called none",
    );
    asked.sql_fails("DROP SEQUENCE r", "there is no sequence called r");
    asked.does("DROP SEQUENCE IF EXISTS r");
    let uncounted = "CREATE TABLE v (day DATE DEFAULT nextval('s'))";
    asked.sql_fails(uncounted, "a default that is");
    asked.does("DROP SEQUENCE s CASCADE");
    asked.changes("INSERT INTO t (a) VALUES ('z')");
    let after = asked.sql("SELECT id FROM t ORDER BY id NULLS FIRST");
    assert_eq!(listed(&after), ["NULL", "1", "2"]);
}

#[test]
fn a_sequence_goes_with_the_column_that_it_belongs_to() {
    let mut asked = having(&[
        "CREATE SEQUENCE s",
        "CREATE SEQUENCE other",
        "CREATE TABLE t (id BIGINT DEFAULT nextval('s'), a TEXT, b BIGINT)",
        "CREATE TABLE u (id BIGINT, a TEXT)",
        "ALTER SEQUENCE s OWNED BY t.a",
    ]);
    let needed = "the default of a column needs the sequence s";
    asked.sql_fails("ALTER TABLE t DROP COLUMN a", needed);
    asked.does("ALTER SEQUENCE s OWNED BY t.id");
    asked.does("ALTER TABLE t DROP COLUMN a");
    assert_eq!(separate(&asked), ["other", "s"]);
    asked.does("ALTER TABLE t DROP COLUMN id");
    assert_eq!(separate(&asked), ["other"]);
    // Whatever counts by one that goes with a table, goes with that too.
    asked.does("CREATE SEQUENCE s OWNED BY t.b");
    asked.does("ALTER TABLE u ALTER COLUMN id SET DEFAULT nextval('s')");
    asked.sql_fails("DROP TABLE t", needed);
    asked.does("ALTER TABLE u ALTER COLUMN id DROP DEFAULT");
    asked.does("ALTER TABLE t ALTER COLUMN b SET DEFAULT nextval('s')");
    asked.does("DROP TABLE t");
    assert_eq!(separate(&asked), ["other"]);
}

#[test]
fn a_sequence_goes_only_with_what_is_there_to_stay() {
    let asked = having(&[
        "CREATE SEQUENCE s",
        "CREATE TABLE t (id BIGINT DEFAULT nextval('s'))",
    ]);
    let whole = asked.held().catalog();
    let (rows, table, id) = found(whole, "t", "id");
    let owned = |catalog: &Catalog| catalog.own(&name("s"), Some((rows, id)));
    let gone = Err(Undeclared::Unnumbered);
    assert!(owned(whole).is_ok());
    let leaving = whole.leave(rows).unwrap();
    assert_eq!(owned(&leaving), gone);
    let without = leaving
        .undeclare(rows, leaving.table(rows).unwrap().since())
        .unwrap();
    assert_eq!(owned(&without), gone);
    // As it comes at first, before its rows are looked through.
    let new = made(whole, "CREATE TABLE t (id BIGINT DEFAULT nextval('s'))");
    let begun = without.declare(rows, &new).unwrap();
    assert_eq!(owned(&begun), gone);
    // And no column comes to count by one that is not there any more.
    let without = without.uncount(&name("s")).unwrap();
    assert_eq!(without.declare(rows, &table), gone);
    assert_eq!(Undeclared::Unnumbered.to_string(), NOT_THERE);
}

#[test]
fn an_edit_holds_as_long_as_the_sequences_that_it_counts_by() {
    let mut asked = having(&["CREATE SEQUENCE s", "CREATE SEQUENCE r"]);
    let parsed = Parsed::of(&Text::sql("SELECT nextval('s')")).unwrap();
    let edit = Edit::new(&parsed, asked.held().catalog(), &BTreeMap::new()).unwrap();
    assert!(edit.holds_by(asked.held().catalog()));
    asked.does("DROP SEQUENCE r");
    assert!(edit.holds_by(asked.held().catalog()));
    asked.does("DROP SEQUENCE s");
    asked.does("CREATE SEQUENCE s");
    assert!(!edit.holds_by(asked.held().catalog()), "it is another");
}

#[test]
fn what_a_sequence_is_told_is_done_at_once() {
    let asked = having(&["CREATE SEQUENCE s", "CREATE TABLE t (id BIGINT)"]);
    for (text, count) in [
        ("CREATE SEQUENCE r", 1),
        ("ALTER SEQUENCE s RESTART WITH 4 OWNED BY t.id", 2),
        ("DROP SEQUENCE s", 1),
    ] {
        let definition = defined(asked.held().catalog(), text);
        assert_eq!(definition.pace(), Pace::AtOnce, "{text}");
        assert_eq!(definition.pieces().count(), count, "{text}");
    }
}

#[test]
fn a_sequence_that_counts_down_ends_at_the_least() {
    let mut asked = having(&["CREATE SEQUENCE s INCREMENT BY -5 MINVALUE -7 MAXVALUE 10"]);
    let many = "SELECT nextval('s') FROM (VALUES (1), (2), (3), (4), (5)) AS v (a)";
    asked.change_fails(many, "reached the last number of the sequence, -7");
}

#[test]
fn a_session_recalls_the_numbers_it_had_last() {
    let asked = having(&["CREATE SEQUENCE s", "CREATE SEQUENCE r"]);
    let [s, r] = ["s", "r"].map(|named| sequence(asked.held().catalog(), named));
    let mut memory = Memory::default();
    let has = |of: &Memory| {
        (
            of.current(&s, Whose::Shared),
            of.current(&r, Whose::Shared),
            of.last(),
        )
    };
    assert_eq!(has(&memory), (None, None, None));
    // One that is set is none that was given last.
    memory.keep(&[Recalled::set(&s, 30)], Whose::Shared);
    assert_eq!(has(&memory), (Some(30), None, None));
    memory.keep(
        &[Recalled::given(&s, 31), Recalled::given(&r, 7)],
        Whose::Shared,
    );
    assert_eq!(has(&memory), (Some(31), Some(7), Some(7)));
    memory.keep(&[Recalled::set(&s, 50)], Whose::Shared);
    assert_eq!(has(&memory), (Some(50), Some(7), Some(7)));
    memory.forget();
    assert_eq!(has(&memory), (None, None, None));
}

#[test]
fn a_sequence_begins_anew_from_the_first_or_from_what_is_said() {
    let asked = having(&[
        "CREATE SEQUENCE s START 5",
        "CREATE TABLE t (id INTEGER GENERATED ALWAYS AS IDENTITY, also SERIAL)",
    ]);
    let catalog = asked.held().catalog();
    let first = |text: &str| {
        let definition = defined(catalog, text);
        let piece = definition.pieces().next().unwrap();
        piece.change(catalog).map_err(|refused| refused.to_string())
    };
    let [s, id] = ["s", "t_id_seq"].map(|named| sequence(catalog, named));
    let column = "ALTER TABLE t ALTER COLUMN id RESTART";
    for (text, wanted) in [
        ("ALTER SEQUENCE s RESTART", (s, 5)),
        ("ALTER SEQUENCE s RESTART WITH 9", (s, 9)),
        (column, (id, 1)),
        (&format!("{column} WITH 7"), (id, 7)),
    ] {
        let wanted = TableChange::Restart(wanted.0, wanted.1);
        assert_eq!(first(text), Ok(wanted), "{text}");
    }
    for (text, why) in [
        ("ALTER TABLE t ALTER COLUMN also RESTART", "identity"),
        ("ALTER SEQUENCE t_id_seq OWNED BY NONE", "another owner"),
    ] {
        let refused = first(text).unwrap_err();
        assert!(refused.contains(why), "{text}: {refused}");
    }
}
