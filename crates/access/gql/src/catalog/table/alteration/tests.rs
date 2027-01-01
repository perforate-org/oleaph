use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use oleaph_codec::{Reader, put_bytes, put_count};
use oleaph_data::PropertyId;

use leaph_sql::schema::Steps;

use crate::catalog::Catalog;
use crate::catalog::index::by::By;
use crate::catalog::index::{Index, IndexId, Phase, Sharing};
use crate::catalog::mark::Mark;
use crate::catalog::name::Name;
use crate::catalog::numbers::Named;
use crate::catalog::permit::{Extent, Permit, Right, Selected};
use crate::catalog::source::Clause;
use crate::catalog::table::alteration::renaming::{adopted, renamed};
use crate::catalog::table::column::Under;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::constraint::condition::Binds;
use crate::catalog::table::kind::Enumerations;
use crate::catalog::table::kind::Kind;
use crate::catalog::table::preset::{Filling, Occasion};
use crate::catalog::table::sequence::{Sequence, Sequences};
use crate::catalog::table::view::{Instead, Virtual, Virtuals};
use crate::catalog::table::{Column, Orphan, Rows, Stage, Table, Tables, Undeclared};
use crate::parsed::{Parsed, Unfit};
use crate::{
    Defining, Definition, IndexChange, IndexExtent, Otherwise, Pace, Query, TableChange, Text,
};

/// When columns are added, and by whom.
fn later() -> Occasion {
    let by = Value::Text("ann".to_owned());
    Occasion::new(Duration::new(1_000, 7), Some(&by))
}

pub(crate) const PERSON: &str = "CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, \
                      age SMALLINT DEFAULT 18)";
pub(crate) const KNOWS: &str = "CREATE EDGE TABLE knows (FROM person TO person, since DATE) \
                     ON DELETE CASCADE STRICT";

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

/// What `sql` changes, and `catalog` with the names that it needs.
pub(crate) fn defined(catalog: &Catalog, sql: &str) -> (TableChange, Catalog) {
    let Err(Unfit::Defining(defining)) = Parsed::of(&Text::sql(sql)) else {
        panic!("{sql} declares nothing");
    };
    let definition = Definition::of(&defining, catalog).unwrap();
    let named = catalog.learn(&definition.names().unwrap()).unwrap();
    let piece = definition.pieces().next().unwrap();
    (piece.change(&named).unwrap(), named)
}

/// `catalog` once `sql` is begun, and what it is of.
pub(crate) fn begun(catalog: &Catalog, sql: &str) -> (Result<Catalog, Undeclared>, Rows) {
    let (change, catalog) = defined(catalog, sql);
    match change {
        TableChange::Make(rows, table, _) => (catalog.declare(rows, &table), rows),
        TableChange::Widen(rows, column, more, _) => {
            (catalog.widen(rows, (&column, &later()), &more), rows)
        }
        TableChange::Require(rows, condition) => (catalog.require(rows, &condition), rows),
        TableChange::Refer(rows, reference) => (catalog.refer(rows, &reference), rows),
        TableChange::Prove(rows, name) => (catalog.prove(rows, &name, Binds::All), rows),
        TableChange::Adopt(rows, key, index) => (adopted(&catalog, (rows, &key), &index), rows),
        TableChange::Narrow(rows, column, ..) => (catalog.narrow(rows, column.property()), rows),
        TableChange::Alter(rows, alteration) => (catalog.alter(rows, &alteration), rows),
        TableChange::Bind(rows, key) => (catalog.bind(rows, &key), rows),
        TableChange::Unbind(rows, name, ..) => (catalog.unbind(rows, &name), rows),
        TableChange::Drop(rows, ..) => (catalog.leave(rows), rows),
        TableChange::Index(_)
        | TableChange::Count(..)
        | TableChange::Own(..)
        | TableChange::Restart(..)
        | TableChange::Recount(..)
        | TableChange::Uncount(..)
        | TableChange::Remark(..)
        | TableChange::Show(..)
        | TableChange::Unshow(..)
        | TableChange::Teach(..)
        | TableChange::Unteach(..)
        | TableChange::Trigger(..)
        | TableChange::Untrigger(..)
        | TableChange::Fill(..)
        | TableChange::Blank(..)
        | TableChange::Enumerate(..)
        | TableChange::Confine(..)
        | TableChange::Relabel(..)
        | TableChange::Unenumerate(..)
        | TableChange::Rename(..)
        | TableChange::House(..)
        | TableChange::Unhouse(..)
        | TableChange::Empty(..)
        | TableChange::Astray(..) => panic!("{sql} is of no table"),
    }
}

/// How a column goes by its domain where there is none.
const fn unconfined(_: &Catalog, _: &Name, _: PropertyId) -> Option<Under> {
    None
}

fn since(catalog: &Catalog, rows: Rows) -> Mark {
    catalog.table(rows).unwrap().since()
}

/// `catalog` once `sql` is carried out.
pub(crate) fn done(catalog: &Catalog, sql: &str) -> (Catalog, Rows) {
    let (begun, rows) = begun(catalog, sql);
    let begun = begun.unwrap();
    (begun.settle(rows, since(&begun, rows)).unwrap(), rows)
}

/// The first column of the table of `rows` in `catalog`.
fn first(catalog: &Catalog, rows: Rows) -> &Column {
    catalog.table(rows).unwrap().columns().first().unwrap()
}

#[test]
fn what_is_begun_of_a_column_is_kept() {
    let (people, _) = done(&Catalog::default(), PERSON);
    let alter = "ALTER TABLE person ALTER COLUMN age TYPE INTEGER";
    let (altering, rows) = begun(&people, alter);
    let altering = altering.unwrap();
    let table = altering.table(rows).unwrap();
    let age = altering.property(&name("age"));
    assert_eq!(table.altered().map(Column::property), age);
    let kept = Catalog::decode(&altering.encode().unwrap()).unwrap();
    assert_eq!(kept, altering);
}

#[test]
fn what_is_of_one_thing_alone_is_done_in_steps() {
    let (people, _) = done(&Catalog::default(), PERSON);
    for (sql, pace) in [
        ("ALTER TABLE person DROP COLUMN age", Pace::Staged),
        ("ALTER TABLE person DROP COLUMN age CASCADE", Pace::AtOnce),
        (
            "ALTER TABLE person ALTER COLUMN age SET NOT NULL",
            Pace::Staged,
        ),
        (
            "ALTER TABLE person ALTER COLUMN age TYPE INTEGER",
            Pace::AtOnce,
        ),
        (
            "ALTER TABLE person DROP COLUMN age, DROP COLUMN name",
            Pace::AtOnce,
        ),
        ("DROP TABLE person", Pace::Staged),
        ("DROP TABLE person, pet", Pace::AtOnce),
        ("DROP INDEX one", Pace::Staged),
        ("DROP INDEX one, two", Pace::AtOnce),
    ] {
        let Err(Unfit::Defining(defining)) = Parsed::of(&Text::sql(sql)) else {
            panic!("{sql} declares nothing");
        };
        let definition = Definition::of(&defining, &people).unwrap();
        assert_eq!(definition.pace(), pace, "{sql}");
    }
}

#[test]
fn what_asks_no_more_of_a_row_holds_at_once() {
    let (people, _) = done(&Catalog::default(), PERSON);
    let alter = |catalog: &Catalog, column, said| {
        let sql = format!("ALTER TABLE person ALTER COLUMN {column} {said}");
        begun(catalog, &sql)
    };
    let looked_for = |catalog: &Catalog, rows| catalog.table(rows).unwrap().altered().is_some();
    for (column, said, is_to_be_seen) in [
        ("age", "SET DEFAULT 20", false),
        ("age", "SET NOT NULL", true),
        ("age", "TYPE INTEGER", true),
        ("name", "SET DEFAULT 'none'", false),
        ("name", "DROP NOT NULL", false),
    ] {
        let (altered, rows) = alter(&people, column, said);
        let altered = altered.unwrap();
        assert_eq!(looked_for(&altered, rows), is_to_be_seen, "{column} {said}");
    }
    // One that is begun may be taken back, but nothing else goes on.
    let needing = alter(&people, "age", "SET NOT NULL").0.unwrap();
    let (back, rows) = alter(&needing, "age", "DROP NOT NULL");
    assert!(!looked_for(&back.unwrap(), rows));
    let (still, _) = alter(&needing, "age", "SET DEFAULT 20");
    assert!(looked_for(&still.unwrap(), rows), "nobody has looked yet");
    let busy = Err(Undeclared::Busy(name("person")));
    assert_eq!(alter(&needing, "name", "DROP NOT NULL").0, busy);
}

#[test]
fn a_primary_key_alone_wants_a_value_in_each_of_its_columns() {
    let brief = "CREATE TABLE brief (a INTEGER, b INTEGER NOT NULL, c INTEGER)";
    let (brief, _) = done(&Catalog::default(), brief);
    for (rank, lacks) in [("PRIMARY KEY", 1), ("UNIQUE", 0)] {
        let (change, named) = defined(&brief, &format!("ALTER TABLE brief ADD {rank} (a, b)"));
        let TableChange::Bind(rows, key) = change else {
            panic!("{rank}: {change:?}");
        };
        let lax = named.table(rows).unwrap().lax(&key);
        let lax: Vec<_> = lax.map(|column| Some(column.property())).collect();
        assert_eq!(lax, vec![named.property(&name("a")); lacks], "{rank}");
        // What is found of the columns is told before that no index keeps the
        // rows apart by them.
        let refused = if lacks > 0 {
            Undeclared::Nullable(name("brief"))
        } else {
            Undeclared::Unkept(name("brief"))
        };
        assert_eq!(named.bind(rows, &key), Err(refused), "{rank}");
    }
    let (bound, _) = begun(&brief, "ALTER TABLE brief ADD PRIMARY KEY (b)");
    assert_eq!(bound, Err(Undeclared::Unkept(name("brief"))));
}

#[test]
fn edges_have_the_columns_with_them_that_they_had_first() {
    let (people, _) = done(&Catalog::default(), PERSON);
    let met = "CREATE EDGE TABLE met (FROM person TO person, day DATE STORAGE INLINE)";
    let (met, rows) = done(&people, met);
    let more = "ALTER TABLE met ADD COLUMN no INTEGER STORAGE INLINE";
    let refused = Undeclared::Laid(met.called(rows));
    assert_eq!(begun(&met, more).0, Err(refused));
    // They still have one that went, for it to come again.
    let (gone, _) = begun(&met, "ALTER TABLE met DROP COLUMN day");
    let again = "ALTER TABLE met ADD COLUMN day DATE STORAGE INLINE";
    assert!(begun(&gone.unwrap(), again).0.is_ok());
}

#[test]
fn a_column_that_numbers_rows_has_numbers_of_its_own() {
    let mut names = BTreeSet::new();
    let mut catalog = Catalog::default();
    for (table, kind, ahead) in [("a", "SMALLSERIAL", 1), ("b", "SERIAL", 1024)] {
        let sql = format!("CREATE TABLE {table} (id {kind}, no BIGSERIAL)");
        let (declared, rows) = done(&catalog, &sql);
        catalog = declared;
        let column = first(&catalog, rows);
        let sequence = column.sequence(rows).unwrap();
        assert_eq!(sequence.ahead(), ahead, "{kind}");
        let of = (rows, column.property());
        let own = Sequence::new(of, Steps::of(column.kind()), since(&catalog, rows));
        assert_eq!(sequence, own, "it begins with its table");
        assert!(
            catalog.sequence_told(&sequence.name()) == Some(sequence),
            "{kind}"
        );
        assert!(names.insert(sequence.name()), "{kind}");
    }
    assert!(catalog.sequence_told(&[]).is_none(), "none is called so");
}

#[test]
fn a_column_tells_which_number_is_the_greatest() {
    for kind in ["SMALLINT", "INTEGER", "BIGINT"] {
        let sql = format!("CREATE TABLE a (id {kind})");
        let (catalog, rows) = done(&Catalog::default(), &sql);
        let number = |value: Value| {
            let bytes = value.to_binary_bytes().unwrap();
            first(&catalog, rows).number(&bytes)
        };
        assert_eq!(number(Value::Int64(7)), Some(7), "{kind}");
        assert_eq!(number(Value::Bool(true)), None, "{kind}");
    }
    let (catalog, rows) = done(&Catalog::default(), "CREATE TABLE a (id TEXT)");
    let text = Value::Text("7".to_owned()).to_binary_bytes().unwrap();
    assert_eq!(first(&catalog, rows).number(&text), None);
}

/// `catalog` with an index that is ready, of the column `property` of
/// `rows`.
pub(crate) fn indexed(
    catalog: &Catalog,
    called: &str,
    rows: Rows,
    property: &str,
) -> (Catalog, IndexId) {
    let by = (rows.carriers(), catalog.property(&name(property)).unwrap());
    let (building, id) = catalog.index(&name(called), by, Sharing::One).unwrap();
    (building.advance(id, Phase::Ready).unwrap(), id)
}

fn label(rows: Rows) -> EdgeLabel {
    let Rows::Edges(label) = rows else {
        panic!("{rows:?} are vertices");
    };
    label
}

fn phase(catalog: &Catalog, id: IndexId) -> Phase {
    catalog.indexes().get(id).unwrap().phase()
}

#[test]
fn tables_come_back_as_they_were_kept() {
    let (person, nodes) = done(&Catalog::default(), PERSON);
    let (both, edges) = done(&person, KNOWS);
    let (wider, _) = begun(
        &both,
        "ALTER TABLE person ADD COLUMN mail TEXT DEFAULT 'none'",
    );
    let wider = wider.unwrap();
    let (leaving, _) = begun(&both, "DROP TABLE knows");
    let (declared, _) = begun(&person, KNOWS);
    let [declared, leaving] = [declared, leaving].map(Result::unwrap);
    let boss = "ALTER TABLE person ADD COLUMN boss INTEGER";
    let (bossed, _) = done(&person, boss);
    let referring = "ALTER TABLE person ADD FOREIGN KEY (boss) REFERENCES person";
    let referring = begun(&bossed, referring).0.unwrap();
    for catalog in [&declared, &person, &both, &wider, &leaving, &referring] {
        let bytes = catalog.encode().unwrap();
        assert_eq!(Catalog::decode(&bytes).as_ref(), Ok(catalog));
    }
    let naming = [&both, &referring].map(|catalog| catalog.tables().are_referring());
    assert_eq!(naming, [false, true]);
    let table = both.table(nodes).unwrap();
    assert_eq!(table.columns().len(), 3);
    let key = table.primary().unwrap();
    assert_eq!(key.by().alone(), both.property(&name("id")));
    assert_eq!(both.tables().orphans(label(edges)), Orphan::Goes);
    for cut in [
        vec![1],
        vec![1, 0, 0, 0, 2, 0, 0],
        vec![1, 0, 0, 0, 0, 0, 0, 4],
    ] {
        assert!(Tables::decode(&mut Reader::new(&cut)).is_err(), "{cut:?}");
    }
}

#[test]
fn a_condition_says_another_thing_only_of_another_type() {
    let sql = "CREATE TABLE sale (price INTEGER, cost INTEGER, no INTEGER, \
               CHECK (price > 0), CHECK (price > cost))";
    let (all, _) = done(&Catalog::default(), sql);
    let altered = |how: &str| {
        let (change, _) = defined(&all, &format!("ALTER TABLE sale ALTER COLUMN {how}"));
        let TableChange::Alter(_, alteration) = change else {
            panic!("{change:?} alters nothing");
        };
        alteration.conditions().len()
    };
    assert_eq!(altered("price SET NOT NULL"), 0);
    assert_eq!(altered("no TYPE BIGINT"), 0);
    assert_eq!(altered("cost TYPE BIGINT"), 1);
    assert_eq!(altered("price TYPE BIGINT"), 2);
}

#[test]
fn a_name_that_was_taken_meanwhile_is_not_given_again() {
    let table = "CREATE TABLE pair (x INTEGER UNIQUE, y INTEGER)";
    let (pair, _) = done(&Catalog::default(), table);
    // Someone says so while neither of the two others is there.
    let wider = "ALTER TABLE pair ADD COLUMN z INTEGER CONSTRAINT k UNIQUE";
    let (change, named) = defined(&pair, wider);
    let TableChange::Widen(rows, column, more, _) = change else {
        panic!("{change:?} adds no column");
    };
    let widened = |catalog: &Catalog| catalog.widen(rows, (&column, &later()), &more).map(|_| ());
    assert_eq!(widened(&named), Ok(()));
    let key = "ALTER TABLE pair ADD CONSTRAINT k UNIQUE (y)";
    let (keyed, _) = done(&indexed(&named, "k", rows, "y").0, key);
    let reference = "ALTER TABLE pair ADD CONSTRAINT k FOREIGN KEY (y) REFERENCES pair (x)";
    let (referring, _) = done(&named, reference);
    for taken in [keyed, referring] {
        assert_eq!(widened(&taken), Err(Undeclared::KeyExists(name("k"))));
    }
}

#[test]
fn a_table_is_declared_once() {
    let (begun_once, rows) = begun(&Catalog::default(), PERSON);
    let begun_once = begun_once.unwrap();
    assert!(begun_once.table(rows).unwrap().is_begun());
    // Whoever declares the same goes on with it.
    let (again, _) = begun(&begun_once, PERSON);
    assert_eq!(again.as_ref(), Ok(&begun_once));
    let other = "CREATE TABLE person (id INTEGER)";
    let person = || name("person");
    assert_eq!(begun(&begun_once, other).0, Err(Undeclared::Busy(person())));
    let settled = begun_once.settle(rows, since(&begun_once, rows)).unwrap();
    assert_eq!(
        settled.settle(rows, since(&begun_once, rows)),
        Ok(settled.clone())
    );
    assert!(settled.mark() > begun_once.mark(), "writers hear of it");
    assert!(settled.version() > begun_once.version(), "and everyone");
    assert!(!settled.table(rows).unwrap().is_begun());
    assert_eq!(begun(&settled, PERSON).0, Err(Undeclared::Exists(person())));
    let edges = "CREATE EDGE TABLE person (FROM person TO person)";
    assert_eq!(begun(&settled, edges).0, Err(Undeclared::Exists(person())));
    let foreign = settled.call(7, &Named::NodeLabel(name("mine"))).unwrap();
    let mine = "CREATE TABLE mine (id INTEGER)";
    assert_eq!(begun(&foreign, mine).0, Err(Undeclared::Foreign(7)));
}

#[test]
fn what_was_seen_for_a_table_that_was_taken_back_says_nothing_of_the_next() {
    let (first, rows) = begun(&Catalog::default(), PERSON);
    let first = first.unwrap();
    let gone = first.undeclare(rows, since(&first, rows)).unwrap();
    assert_eq!(gone.table(rows), None);
    let (second, _) = begun(&gone, PERSON);
    let second = second.unwrap();
    let busy = Err(Undeclared::Busy(name("person")));
    assert_eq!(second.settle(rows, since(&first, rows)), busy);
    assert_eq!(second.undeclare(rows, since(&first, rows)), busy);
    // Nor does it of one that was to go, stayed and is to go again.
    let settled = second.settle(rows, since(&second, rows)).unwrap();
    assert_eq!(settled.undeclare(rows, since(&settled, rows)), busy);
    let leaving = settled.leave(rows).unwrap();
    assert_eq!(leaving.leave(rows), Ok(leaving.clone()));
    let stays = leaving.settle(rows, since(&leaving, rows)).unwrap();
    assert_eq!(stays.undeclare(rows, since(&leaving, rows)), busy);
    let again = stays.leave(rows).unwrap();
    assert_eq!(again.undeclare(rows, since(&leaving, rows)), busy);
    assert!(again.undeclare(rows, since(&again, rows)).is_ok());
}

#[test]
fn a_table_gets_a_column_at_a_time() {
    let (settled, rows) = done(&Catalog::default(), PERSON);
    let add = "ALTER TABLE person ADD COLUMN mail TEXT";
    let (wider, _) = begun(&settled, add);
    let wider = wider.unwrap();
    let mail = wider.property(&name("mail")).unwrap();
    assert_eq!(
        wider.table(rows).unwrap().stage,
        Stage::Widened(mail, later())
    );
    assert_eq!(begun(&wider, add).0, Ok(wider.clone()));
    let busy = Err(Undeclared::Busy(name("person")));
    for sql in [
        "ALTER TABLE person ADD COLUMN mail INTEGER",
        "ALTER TABLE person ADD COLUMN phone TEXT",
        "ALTER TABLE person DROP COLUMN age",
        "DROP TABLE person",
    ] {
        assert_eq!(begun(&wider, sql).0, busy, "{sql}");
    }
    let settled_wider = wider.settle(rows, since(&wider, rows)).unwrap();
    let exists = Err(Undeclared::ColumnExists(name("mail")));
    assert_eq!(begun(&settled_wider, add).0, exists);
    // It may be given up before it holds.
    let (narrow, _) = begun(&wider, "ALTER TABLE person DROP COLUMN mail");
    let narrow = narrow.unwrap();
    assert!(narrow.table(rows).unwrap().is_settled());
    assert_ne!(since(&narrow, rows), since(&wider, rows));
    let no_column = Err(Undeclared::NoColumn(name("mail")));
    assert_eq!(narrow.narrow(rows, mail), no_column);
    let missing = Err(Undeclared::Missing(name("knows")));
    let learnt = narrow.learn([&Named::EdgeLabel(name("knows"))]).unwrap();
    let knows = Rows::Edges(learnt.edge_label(&name("knows")).unwrap());
    assert_eq!(learnt.narrow(knows, mail), missing);
    assert_eq!(learnt.leave(knows), missing);
    assert_eq!(learnt.settle(knows, Mark::default()), missing);
}

#[test]
fn a_table_gets_a_condition_at_a_time() {
    let sql = "CREATE TABLE item (no INTEGER, price INTEGER CHECK (price > 0), CHECK (no > 1))";
    let (coming, rows) = begun(&Catalog::default(), sql);
    let coming = coming.unwrap();
    let unmet = |catalog: &Catalog| {
        let table = catalog.table(rows).unwrap();
        table.unmet().map(|(place, _)| place).collect::<Vec<_>>()
    };
    assert_eq!(unmet(&coming), [0, 1]);
    let settled = coming.settle(rows, since(&coming, rows)).unwrap();
    assert_eq!(unmet(&settled), [0; 0]);

    let add = "ALTER TABLE item ADD CONSTRAINT dear CHECK (price > no)";
    let (requiring, _) = begun(&settled, add);
    let requiring = requiring.unwrap();
    assert_eq!(unmet(&requiring), [2]);
    let table = requiring.table(rows).unwrap();
    assert!(!table.is_settled());
    assert!(requiring.standing().any(|(standing, _)| standing == rows));
    let condition = table.conditions().last().unwrap();
    assert_eq!(condition.says().written(), "price > no");
    assert_eq!(condition.says().properties().count(), 2);
    let bytes = requiring.encode().unwrap();
    assert_eq!(Catalog::decode(&bytes).as_ref(), Ok(&requiring));

    // Whoever declares the same goes on with it, and nobody anything else.
    let again = requiring.require(rows, condition);
    assert_eq!(again.as_ref(), Ok(&requiring));
    let busy = Err(Undeclared::Busy(name("item")));
    let (first, _) = begun(&requiring, "ALTER TABLE item ADD CHECK (no > 2)");
    assert_eq!(first, busy);
    assert_eq!(requiring.unbind(rows, &name("item_no_check")), busy);
    let without = requiring.unbind(rows, condition.name()).unwrap();
    assert!(without.table(rows).unwrap().is_settled());
    assert_eq!(unmet(&without), [0; 0]);
    assert_eq!(without.table(rows).unwrap().conditions().len(), 2);
    assert_ne!(since(&without, rows), since(&requiring, rows));

    let done = requiring.settle(rows, since(&requiring, rows)).unwrap();
    let exists = Err(Undeclared::KeyExists(name("dear")));
    assert_eq!(done.require(rows, condition), exists);
    let size = "ALTER TABLE item ADD COLUMN size INTEGER CHECK (size > no)";
    let (wider, _) = begun(&done, size);
    assert_eq!(unmet(&wider.unwrap()), [3]);
    let (altered, _) = begun(&done, "ALTER TABLE item ALTER COLUMN price SET NOT NULL");
    assert_eq!(unmet(&altered.unwrap()), [0, 2]);
    let (narrow, _) = begun(&done, "ALTER TABLE item DROP COLUMN price");
    let narrow = narrow.unwrap();
    let mut left = narrow.table(rows).unwrap().conditions().iter();
    assert_eq!(left.next().unwrap().name(), &name("item_no_check"));
    assert_eq!(left.next(), None);
}

#[test]
fn a_table_that_edges_go_between_stays() {
    let (person, nodes) = done(&Catalog::default(), PERSON);
    let (both, edges) = done(&person, KNOWS);
    let needed = Err(Undeclared::Needed(name("knows")));
    assert_eq!(both.leave(nodes), needed);
    let leaving = person.leave(nodes).unwrap();
    let busy = Err(Undeclared::Busy(name("person")));
    assert_eq!(begun(&leaving, KNOWS).0, busy);
    let going = both.leave(edges).unwrap();
    let left = going.undeclare(edges, since(&going, edges)).unwrap();
    assert!(left.leave(nodes).is_ok());
}

#[test]
fn the_indexes_of_a_table_go_with_it() {
    let (settled, rows) = done(&Catalog::default(), PERSON);
    let property = |column| settled.property(&name(column)).unwrap();
    let keys = settled.table(rows).unwrap().keys();
    let keys: Vec<_> = keys.iter().map(|key| key.name().as_str()).collect();
    assert_eq!(keys, ["person_pkey", "person_name_key"]);
    let (one, key) = indexed(&settled, "person_pkey", rows, "id");
    let (two, mine) = indexed(&one, "ages", rows, "age");
    let by = |column| (rows.carriers(), property(column));
    let is_unique = |catalog: &Catalog, column| {
        catalog.is_unique(rows.carriers(), &By::from(property(column)), Sharing::One)
    };
    assert!(is_unique(&two, "id"));
    assert!(!is_unique(&two, "name"), "nothing sees to it yet");
    let (building, _) = settled.index(&name("i"), by("id"), Sharing::One).unwrap();
    assert!(!is_unique(&building, "id"));
    let (some, id) = settled.index(&name("i"), by("id"), Sharing::Many).unwrap();
    assert!(!is_unique(&some.advance(id, Phase::Ready).unwrap(), "id"));
    assert_eq!(
        two.is_free(key, &name("person_pkey")),
        Err(Undeclared::Kept(name("person")))
    );
    assert_eq!(two.is_free(mine, &name("mine")), Ok(()));
    let narrow = two.narrow(rows, property("id")).unwrap();
    assert_eq!(
        (phase(&narrow, key), phase(&narrow, mine)),
        (Phase::Leaving, Phase::Ready)
    );
    assert_eq!(narrow.leaving(rows), [key]);
    assert_eq!(narrow.table(rows).unwrap().primary(), None);
    // Those of another table stay.
    let (both, others) = done(&two, "CREATE TABLE city (id INTEGER)");
    let (both, theirs) = indexed(&both, "cities", others, "id");
    let leaving = both.leave(rows).unwrap();
    let gone = leaving.undeclare(rows, since(&leaving, rows)).unwrap();
    assert_eq!(gone.leaving(rows), [key, mine]);
    assert_eq!(gone.leaving(others), []);
    assert_eq!(phase(&gone, theirs), Phase::Ready);
}

#[test]
fn the_indexes_of_edges_go_with_their_table() {
    let (people, _) = done(&Catalog::default(), PERSON);
    let (one, knows) = done(&people, KNOWS);
    let (both, saw) = done(
        &one,
        "CREATE EDGE TABLE saw (FROM person TO person, at DATE)",
    );
    let (some, mine) = indexed(&both, "since", knows, "since");
    let (all, theirs) = indexed(&some, "ats", saw, "at");
    let leaving = all.leave(knows).unwrap();
    let gone = leaving.undeclare(knows, since(&leaving, knows)).unwrap();
    assert_eq!(gone.leaving(knows), [mine]);
    assert_eq!(phase(&gone, theirs), Phase::Ready);
}

#[test]
fn what_never_came_to_hold_leaves_the_indexes_that_were_there() {
    let label = Named::NodeLabel(name("person"));
    let columns = ["id", "name"].map(|column| Named::Property(name(column)));
    let bare = Catalog::default().learn([&label]).unwrap();
    let bare = bare.learn(&columns).unwrap();
    let rows = Rows::Nodes(bare.node_label(&name("person")).unwrap());
    let (before, mine) = indexed(&bare, "names", rows, "name");
    // It may even be called as one of the table would be.
    let (same, theirs) = indexed(&bare, "person_name_key", rows, "name");
    for (catalog, there) in [(before, mine), (same, theirs)] {
        let begun_there = begun(&catalog, PERSON).0.unwrap();
        let (with_key, key) = indexed(&begun_there, "person_pkey", rows, "id");
        let back = with_key.undeclare(rows, since(&with_key, rows)).unwrap();
        assert_eq!(back.leaving(rows), [key]);
        assert_eq!(phase(&back, there), Phase::Ready);
    }
}

#[test]
fn a_table_is_told_of_while_what_it_says_holds() {
    let there = |catalog: &Catalog| catalog.standing().count();
    assert_eq!(there(&begun(&Catalog::default(), PERSON).0.unwrap()), 0);
    let (person, _) = done(&Catalog::default(), PERSON);
    assert_eq!(there(&person), 1);
    let wider = begun(&person, "ALTER TABLE person ADD COLUMN height REAL");
    assert_eq!(there(&wider.0.unwrap()), 1);
    assert_eq!(there(&begun(&person, "DROP TABLE person").0.unwrap()), 0);
}

#[test]
fn a_query_is_told_the_tables_that_it_is_of() {
    let (person, nodes) = done(&Catalog::default(), PERSON);
    let (both, edges) = done(&person, KNOWS);
    let (all, city) = done(&both, "CREATE TABLE city (id INTEGER PRIMARY KEY)");
    let told = all.only_tables(
        &[name("knows")].into(),
        &BTreeSet::new(),
        [const { BTreeSet::new() }; 3],
    );
    let is_there = |rows| told.table(rows).is_some();
    // `src` and `dst` read the keys of what the edges go between.
    assert_eq!([nodes, edges, city].map(is_there), [true, true, false]);
    assert_eq!(told.called(nodes), name("person"));
    assert_eq!(told.property(&name("id")), all.property(&name("id")));
    let table: Option<&Table> = told.table(nodes);
    assert_eq!(table, all.table(nodes));
}

#[test]
fn a_query_that_heeds_tables_is_sure_of_a_graph_since_they_held() {
    let (person, _) = done(&Catalog::default(), PERSON);
    let (catalog, edges) = done(&person, KNOWS);
    let ask = |text: &str| {
        let parsed = Parsed::gql(text).unwrap();
        Query::new(&parsed, &catalog, &BTreeMap::new()).unwrap()
    };
    let earlier = [None, Some(Mark::default()), Some(person.mark())];
    let since = catalog.table(edges).unwrap().sure();
    let heeding = ask("MATCH (:person)-[:knows]->(b:person) RETURN count(*)");
    assert!(heeding.heeds());
    assert_eq!(earlier.map(|mark| heeding.is_sure(mark)), [false; 3]);
    assert!(heeding.is_sure(Some(since)) && heeding.is_sure(Some(catalog.mark())));
    let other = ask("MATCH (a:person) RETURN a.name");
    assert!(!other.heeds());
    assert_eq!(earlier.map(|mark| other.is_sure(mark)), [true; 3]);
}

/// `catalog` with the sequence that `sql` makes.
pub(crate) fn counting(catalog: &Catalog, sql: &str) -> Catalog {
    match defined(catalog, sql) {
        (TableChange::Count(name, separate, _), catalog) => {
            catalog.count(&name, &separate).unwrap()
        }
        (change, _) => panic!("{sql}: {change:?}"),
    }
}

#[test]
fn a_query_is_told_the_sequences_that_it_reads_and_what_they_number() {
    let (mut catalog, people) = done(&Catalog::default(), PERSON);
    for sql in [
        "CREATE SEQUENCE alone",
        "CREATE SEQUENCE of_age OWNED BY person.age",
    ] {
        catalog = counting(&catalog, sql);
    }
    let (catalog, counted) = done(&catalog, "CREATE TABLE counted (id SERIAL)");
    let sequence = |of: &str| catalog.sequence_by(&[of]).unwrap().unwrap();
    for (of, separate, tables) in [
        ("alone", vec!["alone"], [false, false]),
        ("of_age", vec!["of_age"], [true, false]),
        ("counted_id_seq", vec![], [false, true]),
    ] {
        let read = [sequence(of)].into();
        let told = catalog.only_tables(&BTreeSet::new(), &read, Default::default());
        let names: Vec<_> = told.separate().map(|(name, _)| name.to_string()).collect();
        assert_eq!(names, separate, "{of}");
        let is_there = |rows| told.table(rows).is_some();
        assert_eq!([people, counted].map(is_there), tables, "{of}");
        assert_eq!(told.sequence_by(&[of]), catalog.sequence_by(&[of]), "{of}");
    }
}

/// The names that `parsed` hands on for a query by `catalog`.
fn handed(parsed: &Parsed, catalog: &Catalog) -> Catalog {
    let prepared = parsed.prepared(catalog, &BTreeMap::new()).unwrap();
    prepared.names.catalog.clone()
}

#[test]
fn a_query_in_gql_hands_on_the_sequence_that_it_reads() {
    let (person, people) = done(&Catalog::default(), PERSON);
    let catalog = counting(&person, "CREATE SEQUENCE s");
    let last = "CALL pg_sequence_last_value(['s']) YIELD value RETURN value";
    for (text, wanted) in [(last, 1), ("MATCH (a:person) RETURN a.name", 0)] {
        let names = handed(&Parsed::gql(text).unwrap(), &catalog);
        assert_eq!(names.separate().count(), wanted, "{text}");
    }
    // Without one, it is no more than whoever only reads goes by.
    let names = handed(
        &Parsed::gql("MATCH (a:person) RETURN a.name").unwrap(),
        &catalog,
    );
    let keys = [&catalog, &names].map(|of| of.table(people).unwrap().keys().len());
    assert_eq!(keys, [2, 1]);
}

#[test]
fn a_sequence_is_seen_with_the_column_that_it_belongs_to() {
    let (mut catalog, _) = done(&Catalog::default(), PERSON);
    for sql in [
        "CREATE SEQUENCE alone",
        "CREATE SEQUENCE of_age OWNED BY person.age",
        "CREATE SEQUENCE of_name OWNED BY person.name",
    ] {
        catalog = counting(&catalog, sql);
    }
    let person = || Selected::Nodes(name("person"));
    let see = Permit::new(person(), Right::See);
    let age = Extent::Property(name("age"));
    let read = Permit::new(person(), Right::Read(age));
    let seen = |permits: &[&Permit]| {
        let allowed = permits.iter().copied().cloned().collect();
        let seen = catalog.seen(&catalog.visible(&allowed), None);
        let all = seen.separate().map(|(name, _)| name.to_string());
        all.collect::<Vec<_>>()
    };
    assert_eq!(seen(&[&see, &read]), ["of_age"]);
    for some in [&see, &read] {
        assert!(seen(&[some]).is_empty(), "{some:?}");
    }
}

#[test]
fn sequences_are_kept_in_the_order_of_their_names() {
    let entry = |named: &str| {
        let catalog = counting(&Catalog::default(), &format!("CREATE SEQUENCE {named}"));
        let mut bytes = Vec::new();
        catalog.tables.sequences.encode(&mut bytes).unwrap();
        bytes.split_off(4)
    };
    let [a, b] = ["a", "b"].map(entry);
    for (entries, count) in [([&a, &b], Some(2)), ([&b, &a], None), ([&a, &a], None)] {
        let mut bytes = 2_u32.to_le_bytes().to_vec();
        bytes.extend(entries.into_iter().flatten());
        let read = Sequences::decode(&mut Reader::new(&bytes));
        assert_eq!(read.ok().map(|all| all.iter().count()), count);
    }
}

/// Types called as `names` are, each with the labels `lo` and `hi`, and each of
/// the version that comes with it.
fn labelled(names: &[(&str, u64)]) -> Enumerations {
    let none = Enumerations::default();
    names.iter().fold(none, |types, &(each, version)| {
        let labels = ["lo", "hi"].map(str::to_owned).to_vec();
        types.with(&name(each), labels, version).unwrap()
    })
}

/// How the type called `named` with `labels` is kept.
fn kept(named: &str, labels: &[&str]) -> Vec<u8> {
    let mut bytes = Vec::new();
    name(named).encode(&mut bytes).unwrap();
    bytes.extend(7_u64.to_le_bytes());
    put_count(&mut bytes, labels.len()).unwrap();
    for label in labels {
        put_bytes(&mut bytes, label.as_bytes()).unwrap();
    }
    bytes
}

#[test]
fn types_are_kept_with_what_they_came_with() {
    let types = labelled(&[("mood", 7), ("size", 8)]);
    let since: Vec<_> = types.iter().map(|(_, of)| of.since()).collect();
    assert_eq!(since, [7, 8]);
    let mut bytes = Vec::new();
    types.encode(&mut bytes).unwrap();
    assert_eq!(Enumerations::decode(&mut Reader::new(&bytes)), Ok(types));
}

#[test]
fn no_type_or_label_is_read_twice() {
    for (entries, count) in [
        (vec![kept("a", &["x", "y"]), kept("b", &["x"])], Some(2)),
        (vec![kept("a", &["x"]), kept("A", &["x"])], None),
        (vec![kept("a", &["x", "x"])], None),
    ] {
        let mut bytes = Vec::new();
        put_count(&mut bytes, entries.len()).unwrap();
        bytes.extend(entries.concat());
        let read = Enumerations::decode(&mut Reader::new(&bytes));
        assert_eq!(read.ok().map(|all| all.iter().count()), count);
    }
}

#[test]
fn a_column_is_kept_with_the_label_that_is_to_go() {
    let types = labelled(&[("mood", 7)]);
    let (_, mood) = types.get(&name("mood")).unwrap();
    let says = ValueType::Enumerated(Box::new(mood.says().clone()));
    let plain = Kind::new(&says).unwrap();
    let rewording = plain.clone().reworded(["lo", "low"].map(str::to_owned));
    assert_ne!(plain, rewording);
    for kind in [plain, rewording] {
        let mut bytes = Vec::new();
        kind.encode(&mut bytes).unwrap();
        assert_eq!(Kind::decode(&mut Reader::new(&bytes), &types), Ok(kind));
    }
}

#[test]
fn a_view_keeps_the_version_that_its_name_came_with() {
    let view = |query: &str| Virtual::new(query, vec![name("one")], BTreeMap::new());
    let first = Virtuals::default();
    let shown = |views: &Virtuals, called: &str, version| {
        let one = view("SELECT 1 AS one");
        let views = views.with((&name(called), &one), Instead::Goes, version);
        views.unwrap()
    };
    let views = shown(&shown(&first, "a", 7), "b", 8);
    let again = shown(&views, "A", 9);
    let since = |all: &Virtuals| -> Vec<_> { all.iter().map(|(_, v)| v.since()).collect() };
    assert_eq!([since(&views), since(&again)], [[7, 8], [7, 8]]);
}

#[test]
fn a_sequence_of_a_column_is_found_whatever_the_case() {
    let (catalog, pay) = done(&Catalog::default(), "CREATE TABLE pay (id SERIAL)");
    let own = first(&catalog, pay).sequence(pay);
    assert!(own.is_some());
    for called in ["pay_id_seq", "PAY_id_SEQ"] {
        assert_eq!(catalog.sequence(called), own, "{called}");
        let whole = format!("public.{called}");
        assert_eq!(catalog.sequence_by(&[whole]), Ok(own), "{called}");
    }
    assert_eq!(catalog.sequence("pays_id_seq"), None);
}

#[test]
fn a_new_name_is_heard_of_as_far_as_anyone_goes_by_the_old_one() {
    let sql = "CREATE TABLE person (id SERIAL, mail TEXT, CONSTRAINT mails UNIQUE (mail))";
    let (catalog, _) = done(&Catalog::default(), "CREATE TABLE letter (post TEXT)");
    let (catalog, rows) = done(&catalog, sql);
    let (catalog, id) = indexed(&catalog, "mails", rows, "mail");
    let named = |subject: &Subject, now: &str| {
        let restate = |_: &Catalog, _, clause: &Clause| Some(clause.clone());
        renamed(&catalog, (subject, &name(now)), restate, unconfined).unwrap()
    };
    // Nobody has a sequence in what they write.
    let counted = named(&Subject::Sequence(name("person_id_seq")), "nr");
    assert_eq!(counted.sequence("nr"), catalog.sequence("person_id_seq"));
    assert_eq!(counted.sequence("person_id_seq"), None);
    assert_eq!(counted.mark(), catalog.mark());
    let bound = named(&Subject::Rule(rows, name("mails")), "posts");
    assert_eq!(bound.index_of(id).map(Index::name), Some(&name("posts")));
    assert!(bound.table(rows).unwrap().key(&name("posts")).is_some());
    assert!(bound.mark() > catalog.mark());
    let (catalog, plain) = indexed(&catalog, "ids", rows, "id");
    let told = renamed(
        &catalog,
        (&Subject::Index(plain), &name("nrs")),
        |_, _, _| None,
        unconfined,
    );
    let told = told.unwrap();
    assert_eq!(told.index_of(plain).map(Index::name), Some(&name("nrs")));
    assert_eq!(told.table(rows), catalog.table(rows));
    let [mail, post] = ["mail", "post"].map(|column| catalog.property(&name(column)).unwrap());
    let sent = named(&Subject::Column(rows, mail), "post");
    let columns = sent.table(rows).unwrap().columns();
    assert_eq!(columns.last().map(Column::property), Some(post));
}

/// `catalog` with the index that `sql` declares.
fn with_index(catalog: &Catalog, sql: &str) -> (Catalog, IndexId) {
    let (change, catalog) = defined(catalog, sql);
    let TableChange::Index(IndexChange::Make {
        name, of, by, only, ..
    }) = change
    else {
        panic!("{sql} is of no index");
    };
    let by = by.iter().map(|one| one.sorted(&catalog).unwrap());
    let extent = IndexExtent::from(By::new(by).unwrap()).only(only);
    let extent = (of.carriers(&catalog).unwrap(), extent);
    catalog.index(&name, extent, Sharing::Many).unwrap()
}

#[test]
fn an_index_without_a_name_goes_on_by_that_of_the_same_alone() {
    let (letters, _) = done(
        &Catalog::default(),
        "CREATE TABLE letter (post TEXT, at INT)",
    );
    let (catalog, _) = done(&letters, "CREATE TABLE city (post TEXT)");
    let called = |held: &Catalog, sql: &str| {
        let (change, _) = defined(held, sql);
        let TableChange::Index(IndexChange::Make { name, .. }) = change else {
            panic!("{sql} is of no index");
        };
        name.to_string()
    };
    let own = "CREATE INDEX ON letter (post) WHERE at > 3";
    let (begun, id) = with_index(&catalog, own);
    assert_eq!(called(&catalog, own), "letter_post_idx");
    assert_eq!(called(&begun, own), "letter_post_idx");
    let ready = begun.advance(id, Phase::Ready).unwrap();
    assert_eq!(called(&ready, own), "letter_post_idx1");
    for other in [
        "CREATE INDEX ON letter (post)",
        "CREATE UNIQUE INDEX ON letter (post) WHERE at > 3",
    ] {
        assert_eq!(called(&begun, other), "letter_post_idx1", "{other}");
    }
    for other in ["city (post)", "letter (at)"] {
        let made = format!("CREATE INDEX letter_post_idx ON {other}");
        let (foreign, _) = with_index(&catalog, &made);
        let plain = called(&foreign, "CREATE INDEX ON letter (post)");
        assert_eq!(plain, "letter_post_idx1", "{other}");
    }
}

#[test]
fn an_index_goes_by_what_is_said_again_of_a_column_called_otherwise() {
    let sql = "CREATE TABLE letter (post TEXT, at INT)";
    let (catalog, rows) = done(&Catalog::default(), sql);
    let made = "CREATE INDEX late ON letter (lower(post)) WHERE at > 3";
    let (catalog, id) = with_index(&catalog, made);
    let (catalog, same) = with_index(&catalog, &made.replace("late", "later"));
    assert_eq!(id, same, "it is there by both names");
    let (_, other) = begun(&catalog, "CREATE TABLE city (id INTEGER)");
    let mail = catalog.learn(&[Named::Property(name("mail"))]).unwrap();
    let post = catalog.property(&name("post")).unwrap();
    let restate = |_: &Catalog, of, clause: &Clause| (of != other).then(|| clause.clone());
    let subject = Subject::Column(rows, post);
    let sent = renamed(&mail, (&subject, &name("mail")), restate, unconfined).unwrap();
    let written = |of: &Catalog| {
        let each = of.each_index().map(|(_, index)| {
            let told = |clause: &Clause| (clause.called().to_owned(), clause.written().to_owned());
            let clauses: Vec<_> = index.clauses().map(told).collect();
            (index.name().to_string(), clauses)
        });
        each.collect::<Vec<_>>()
    };
    let told = |lower: &str| {
        let clauses = [("lower", lower), ("expr", "at > 3")];
        clauses.map(|(called, says)| (called.to_owned(), says.to_owned()))
    };
    for (held, lower) in [(&catalog, "lower(post)"), (&sent, "lower(mail)")] {
        let wanted = ["late", "later"].map(|name| (name.to_owned(), told(lower).to_vec()));
        assert_eq!(written(held), wanted);
    }
}

#[test]
fn an_index_is_told_of_by_each_of_its_names_alone() {
    let sql = "CREATE TABLE person (id INT, mail TEXT)";
    let (catalog, rows) = done(&Catalog::default(), sql);
    let (one, _) = indexed(&catalog, "mails", rows, "mail");
    let (both, _) = indexed(&one, "more", rows, "mail");
    let each = |of: &Catalog| of.each_index().collect::<Vec<_>>();
    let [alone, each] = [&one, &both].map(each);
    assert_eq!(each.len(), 2);
    assert_eq!(each[0], alone[0], "the other name is not told of");
    assert_eq!(each[1].1.name(), &name("more"));
}

#[test]
fn a_view_called_otherwise_leaves_all_else() {
    let (catalog, rows) = done(&Catalog::default(), "CREATE TABLE letter (post TEXT)");
    let (change, catalog) = defined(&catalog, "CREATE VIEW sent AS SELECT post FROM letter");
    let TableChange::Show(called, view, instead) = change else {
        panic!("no view");
    };
    let unread = |of: &Catalog| of.show(&called, &view, instead).map(drop);
    let missing = Err(Undeclared::Missing(name("letter")));
    assert_eq!(unread(&Catalog::default()), missing);
    let (other, _) = done(&Catalog::default(), "CREATE TABLE letter (id INT)");
    assert_eq!(unread(&other), Err(Undeclared::NoColumn(name("post"))));
    let catalog = catalog.show(&called, &view, instead).unwrap();
    let restate = |_: &Catalog, _, _: &Clause| None;
    let subject = Subject::View(name("sent"));
    let next = renamed(&catalog, (&subject, &name("gone")), restate, unconfined).unwrap();
    assert!(next.view(&name("sent")).is_none());
    let shown = |of: &Catalog, sought| {
        of.view(&name(sought))
            .map(|(_, one)| one.columns().to_vec())
    };
    assert_eq!(shown(&next, "gone"), shown(&catalog, "sent"));
    assert!(shown(&next, "gone").is_some());
    assert_eq!(next.table(rows), catalog.table(rows));
}

#[test]
fn a_table_may_not_be_called_as_another_is() {
    let (catalog, letters) = done(&Catalog::default(), "CREATE TABLE letter (post TEXT)");
    let (catalog, cities) = done(&catalog, "CREATE TABLE city (id INTEGER)");
    let to = |now: &str| {
        let restate = |_: &Catalog, _, clause: &Clause| Some(clause.clone());
        renamed(
            &catalog,
            (&Subject::Table(letters), &name(now)),
            restate,
            unconfined,
        )
    };
    let mail = to("mail").unwrap();
    assert_eq!(mail.called(letters), name("mail"));
    assert_eq!(mail.table(cities), catalog.table(cities));
    assert_eq!(mail.labelled(&name("MAIL")), [Some(letters), None]);
    assert_eq!(mail.labelled(&name("letter")), [None; 2]);
    assert!(to("CITY").is_err());
}

#[test]
fn a_key_keeps_the_name_that_it_goes_by() {
    let sql = "CREATE TABLE person (mail TEXT, CONSTRAINT mails UNIQUE (mail))";
    let (catalog, rows) = done(&Catalog::default(), sql);
    let (catalog, id) = indexed(&catalog, "mails", rows, "mail");
    let (catalog, same) = indexed(&catalog, "more", rows, "mail");
    assert_eq!(same, id, "they are one");
    let kept = Err(Undeclared::Kept(name("person")));
    assert_eq!(catalog.is_free(id, &name("mails")), kept);
    assert_eq!(catalog.is_free(id, &name("more")), Ok(()));
}

#[test]
fn what_is_told_apart_only_among_some_is_told_from_what_always_is() {
    let (letters, rows) = done(
        &Catalog::default(),
        "CREATE TABLE letter (post TEXT, at INT)",
    );
    let (catalog, others) = done(&letters, "CREATE TABLE city (id INTEGER)");
    let (catalog, _) = indexed(&catalog, "posts", rows, "post");
    let sql = "CREATE UNIQUE INDEX late ON letter (post) WHERE at > 3";
    let (change, catalog) = defined(&catalog, sql);
    let TableChange::Index(IndexChange::Make { only, .. }) = change else {
        panic!("{sql} is of no index");
    };
    let extent = |of| {
        let post = catalog.property(&name("post")).unwrap();
        (of, IndexExtent::from(post).only(only.clone()))
    };
    let begun = |called, of: Rows, sharing| {
        let index = catalog.index(&name(called), extent(of.carriers()), sharing);
        index.unwrap()
    };
    let arbiters = |held: &Catalog| {
        let arbiters = held.arbiters(rows.carriers());
        arbiters
            .map(|index| index.name().to_string())
            .collect::<Vec<_>>()
    };
    let (building, late) = begun("late", rows, Sharing::One);
    assert_eq!(arbiters(&building).len(), 0, "nothing sees to it yet");
    let whole = building.advance(late, Phase::Ready).unwrap();
    assert_eq!(arbiters(&whole), ["late"]);
    assert_eq!(whole.unique(rows.carriers()).count(), 1);
    for (of, sharing) in [(rows, Sharing::Many), (others, Sharing::One)] {
        let (some, other) = begun("other", of, sharing);
        let ready = some.advance(other, Phase::Ready).unwrap();
        assert_eq!(arbiters(&ready).len(), 0, "{sharing:?}");
    }
}

#[test]
fn numbers_are_for_whoever_may_make_or_write_what_has_them() {
    let catalog = Catalog::default();
    let (catalog, nodes) = done(&catalog, "CREATE TABLE person (id SERIAL, age INT)");
    let edge = "CREATE EDGE TABLE knows (FROM person TO person, no SERIAL, since DATE)";
    let (catalog, edges) = done(&catalog, edge);
    let catalog = counting(&catalog, "CREATE SEQUENCE own OWNED BY person.age");
    let catalog = counting(&catalog, "CREATE SEQUENCE alone");
    let own = catalog.sequence("own").unwrap();
    let id = first(&catalog, nodes).sequence(nodes).unwrap();
    let no = first(&catalog, edges).sequence(edges).unwrap();
    let some = |text: &str| Extent::Property(name(text));
    let person = || Selected::Nodes(name("person"));
    let knows = || Selected::Edges(name("knows"));
    for (of, right, wanted) in [
        (person(), Right::See, vec![]),
        (person(), Right::Read(Extent::All), vec![]),
        (person(), Right::Delete, vec![]),
        (person(), Right::Create(some("other")), vec![id, own]),
        (person(), Right::Update(some("id")), vec![id]),
        (person(), Right::Update(some("age")), vec![own]),
        (knows(), Right::Create(some("since")), vec![no]),
        (knows(), Right::Update(some("no")), vec![no]),
        (knows(), Right::Update(some("since")), vec![]),
        (
            Selected::AllNodes,
            Right::Create(Extent::All),
            vec![id, own],
        ),
    ] {
        let said = format!("{of:?} {right:?}");
        let allowed = std::iter::once(Permit::new(of, right)).collect();
        let counted = catalog.countable(&catalog.writable(&allowed, &[]));
        assert_eq!(counted, wanted.into_iter().collect(), "{said}");
    }
}

/// `catalog` with a table `copy` whose column has the numbers of `pet.no`, and the
/// rows of both.
fn sharing(catalog: &Catalog) -> (Catalog, [Rows; 2]) {
    let (one, pet) = done(catalog, "CREATE TABLE pet (no SERIAL, name TEXT)");
    let copy = "CREATE TABLE copy (nr INT DEFAULT nextval('pet_no_seq'), name TEXT)";
    let (both, copy) = done(&one, copy);
    (both, [pet, copy])
}

#[test]
fn a_column_may_count_by_the_sequence_of_another() {
    let (catalog, [pet, copy]) = sharing(&Catalog::default());
    let own = first(&catalog, pet).sequence(pet).unwrap();
    let next = Some(Filling::Next(own));
    assert_eq!(first(&catalog, copy).filling(), next);
    let kept = Catalog::decode(&catalog.encode().unwrap()).unwrap();
    assert_eq!(kept, catalog);
    assert!(catalog.is_counting(copy, &name("PET_no_seq")));
    assert!(!catalog.is_counting(pet, &name("pet_no_seq")), "its own");
    assert!(!catalog.is_counting(copy, &name("other")));

    // It goes on as that, whatever becomes of the column.
    let (wide, _) = begun(&catalog, "ALTER TABLE pet ALTER COLUMN no TYPE BIGINT");
    let wide = wide.unwrap();
    let wider = first(&wide, pet).sequence(pet).unwrap();
    assert_ne!(wider, own);
    assert_eq!(first(&wide, copy).filling(), Some(Filling::Next(wider)));

    // What it needs stays, unless it is no longer to count by that.
    let numbering = Undeclared::Numbering(name("pet_no_seq"));
    for sql in [
        "DROP TABLE pet",
        "ALTER TABLE pet DROP COLUMN no",
        "ALTER TABLE pet ALTER COLUMN no DROP DEFAULT",
    ] {
        assert_eq!(begun(&catalog, sql).0, Err(numbering.clone()), "{sql}");
        let plain = catalog.unnumber(&name("pet_no_seq"));
        assert_eq!(first(&plain, copy).filling(), None);
        assert_eq!(first(&plain, pet).sequence(pet), Some(own));
        assert!(begun(&plain, sql).0.is_ok(), "{sql}");
    }
    for sql in ["ALTER TABLE pet DROP COLUMN name", "DROP TABLE copy"] {
        assert!(begun(&catalog, sql).0.is_ok(), "{sql}");
    }
}

#[test]
fn a_column_counts_by_no_sequence_that_may_not_come_to_be() {
    let (plain, _) = done(&Catalog::default(), "CREATE TABLE pet (name TEXT)");
    let (wider, _) = begun(&plain, "ALTER TABLE pet ADD COLUMN no SERIAL");
    let wider = wider.unwrap();
    let copy = "CREATE TABLE copy (nr INT DEFAULT nextval('pet_no_seq'))";
    assert_eq!(begun(&wider, copy).0, Err(Undeclared::Unnumbered));
}

/// What `sql` declares.
fn defining(sql: &str) -> Defining {
    let Err(Unfit::Defining(defining)) = Parsed::of(&Text::sql(sql)) else {
        panic!("{sql} declares nothing");
    };
    defining
}

/// The first that `sql` changes in `catalog`, or why it may not.
fn changed(catalog: &Catalog, sql: &str) -> Result<TableChange, String> {
    let defining = defining(sql);
    let definition = Definition::of(&defining, catalog).map_err(|unfit| unfit.to_string())?;
    let piece = definition.pieces().next().ok_or("nothing")?;
    piece.change(catalog).map_err(|refused| refused.to_string())
}

#[test]
fn a_key_is_called_as_no_condition_of_its_table_is() {
    let housed = Catalog::default().house(&name("shop")).unwrap();
    let sql = "CREATE TABLE shop.t (a INT, CONSTRAINT c CHECK (a > 0))";
    let (catalog, _) = done(&housed, sql);
    let key = |called: &str| {
        let added = format!("ALTER TABLE shop.t ADD CONSTRAINT {called} UNIQUE (a)");
        changed(&catalog, &added)
    };
    assert!(matches!(key("d"), Ok(TableChange::Bind(..))));
    let there = Undeclared::KeyExists(name("c"));
    assert_eq!(key("c"), Ok(TableChange::Astray(there, Otherwise::Fails)));
}

#[test]
fn a_type_and_an_index_go_by_their_schemas() {
    let housed = Catalog::default().house(&name("shop")).unwrap();
    let catalog = housed.enumerate(&name("mood"), &["ok".to_owned()]).unwrap();
    let moved = changed(&catalog, "ALTER TYPE mood SET SCHEMA shop");
    assert!(matches!(moved, Ok(TableChange::Rename(_))), "{moved:?}");
    let (catalog, plain) = done(&catalog, "CREATE TABLE t (a INT)");
    let (catalog, within) = done(&catalog, "CREATE TABLE shop.t (a INT)");
    let (catalog, _) = indexed(&catalog, "i", plain, "a");
    let (catalog, _) = indexed(&catalog, "shop.i", within, "a");
    for (index, now) in [("i", "j"), ("shop.i", "shop.j")] {
        let sql = format!("ALTER INDEX {index} RENAME TO j");
        let Ok(TableChange::Rename(renaming)) = changed(&catalog, &sql) else {
            panic!("{sql} calls nothing otherwise");
        };
        let next = renaming.done(&catalog).unwrap();
        assert!(next.index_named(&name(now)).is_some(), "{sql}");
    }
}

#[test]
fn a_table_like_others_is_there_already_only_where_it_may_be() {
    let (catalog, _) = done(&Catalog::default(), "CREATE TABLE t (a INT)");
    for (sql, is_done) in [
        ("CREATE TABLE IF NOT EXISTS t (LIKE u)", true),
        ("CREATE TABLE IF NOT EXISTS v (LIKE u)", false),
        ("CREATE TABLE t (LIKE u)", false),
        ("CREATE TABLE v (LIKE u)", false),
    ] {
        let made = defining(sql);
        assert_eq!(
            made.likened().unwrap().skipped(&catalog).is_some(),
            is_done,
            "{sql}"
        );
        let refused = changed(&catalog, sql).unwrap_err();
        assert!(refused.contains("something else at once"), "{refused}");
    }
}

#[test]
fn a_schema_that_goes_takes_all_in_it_with_it() {
    let housed = Catalog::default().house(&name("shop")).unwrap();
    let typed = housed
        .enumerate(&name("shop.mood"), &["ok".to_owned()])
        .unwrap();
    let catalog = counting(&typed, "CREATE SEQUENCE shop.s");
    let (catalog, rows) = done(&catalog, "CREATE TABLE shop.t (id INT PRIMARY KEY)");
    let (catalog, _) = done(&catalog, "CREATE TABLE t (id INT PRIMARY KEY)");
    let together = |sql: &str| {
        let made = defining(sql);
        let definition = Definition::of(&made, &catalog).unwrap();
        definition.together(&catalog).unwrap()
    };
    let gone = together("DROP SCHEMA shop CASCADE");
    let is_table =
        |change: &TableChange| matches!(change, TableChange::Drop(of, ..) if *of == rows);
    assert!(gone.iter().any(is_table));
    // The schema itself, a table, a sequence and a type.
    assert_eq!(gone.len(), 4, "{gone:?}");
    assert_eq!(together("DROP SCHEMA shop").len(), 1);
}

#[test]
fn a_key_that_another_sees_to_is_none_of_its_own() {
    let sql = "CREATE TABLE t (a INT PRIMARY KEY, b INT, UNIQUE (a), UNIQUE (b), UNIQUE (a, b))";
    let (catalog, rows) = done(&Catalog::default(), sql);
    assert_eq!(catalog.table(rows).unwrap().keys().len(), 3);
}

#[test]
fn a_table_like_another_is_told_of_after_it_is_there() {
    let made = defining("CREATE TABLE t (LIKE u INCLUDING ALL)");
    let more = made.likened().unwrap().more();
    let [(like, queries)] = more.as_slice() else {
        panic!("{more:?}");
    };
    assert_eq!(*like, "u");
    assert!(!queries.is_empty(), "{more:?}");
}

#[test]
fn a_table_of_a_query_is_made_unless_it_may_be_there() {
    let (catalog, _) = done(&Catalog::default(), "CREATE TABLE t (a INT)");
    for (sql, steps) in [
        ("CREATE TABLE IF NOT EXISTS t AS SELECT 1 AS a", 0),
        ("CREATE TABLE IF NOT EXISTS v AS SELECT 1 AS a", 2),
        ("CREATE TABLE t AS SELECT 1 AS a", 2),
    ] {
        let made = defining(sql);
        let derived = made.derived().unwrap();
        let shape = Parsed::of(&derived.query()).unwrap().shape(&catalog);
        let told = derived.steps(&shape.unwrap(), &catalog).unwrap();
        assert_eq!(told.len(), steps, "{sql}");
    }
}

#[test]
fn a_condition_that_binds_what_is_written_comes_to_bind_all() {
    let item = "CREATE TABLE item (no INTEGER, price INTEGER)";
    let (settled, rows) = done(&Catalog::default(), item);
    let add = "ALTER TABLE item ADD CONSTRAINT dear CHECK (price > no) NOT VALID";
    let coming = begun(&settled, add).0.unwrap();
    let table = |catalog: &Catalog| catalog.table(rows).unwrap().clone();
    let binds = |catalog: &Catalog| table(catalog).conditions()[0].binds();
    assert!(!table(&coming).is_settled());
    assert!(!table(&coming).is_unproven(), "nothing is to be looked at");
    let there = coming.settle(rows, since(&coming, rows)).unwrap();
    assert_eq!(binds(&there), Binds::Written);
    let altered = begun(&there, "ALTER TABLE item ALTER COLUMN price SET NOT NULL");
    assert!(!table(&altered.0.unwrap()).is_unproven());

    let dear = name("dear");
    let prove = "ALTER TABLE item VALIDATE CONSTRAINT dear";
    let proving = begun(&there, prove).0.unwrap();
    assert!(table(&proving).is_unproven());
    assert!(!table(&proving).is_settled());
    let bytes = proving.encode().unwrap();
    assert_eq!(Catalog::decode(&bytes).as_ref(), Ok(&proving));
    // Whoever says so again goes on with it, and nobody else with anything.
    assert_eq!(proving.prove(rows, &dear, Binds::All), Ok(proving.clone()));
    let other = "ALTER TABLE item ADD CHECK (no > 2)";
    assert_eq!(
        begun(&proving, other).0,
        Err(Undeclared::Busy(name("item")))
    );
    let busy = proving.prove(rows, &name("other"), Binds::All);
    assert_eq!(busy, Err(Undeclared::Busy(name("item"))));

    let back = proving.prove(rows, &dear, Binds::Written).unwrap();
    assert!(table(&back).is_settled());
    assert_eq!(binds(&back), Binds::Written);
    assert_ne!(since(&back, rows), since(&proving, rows));
    let holds = proving.settle(rows, since(&proving, rows)).unwrap();
    assert_eq!(binds(&holds), Binds::All);
    assert!(!table(&holds).is_unproven());
    assert_eq!(holds.prove(rows, &dear, Binds::All), Ok(holds.clone()));
    let none = Err(Undeclared::NoKey(name("other")));
    assert_eq!(holds.prove(rows, &name("other"), Binds::All), none);
    let missing = holds.prove(Rows::Nodes(NodeLabel::new(0x8009)), &dear, Binds::All);
    assert!(matches!(missing, Err(Undeclared::Missing(_))));
}

/// `catalog` with the domain that `sql` declares, as `earlier` had what that names.
fn confined(catalog: &Catalog, earlier: &Catalog, sql: &str) -> Catalog {
    let (change, _) = defined(earlier, sql);
    let TableChange::Confine(called, domain) = change else {
        panic!("{sql} declares no domain");
    };
    catalog.confine(&called, &domain).unwrap()
}

#[test]
fn a_column_goes_by_its_domain_wherever_it_moves_and_shows_none_of_it_unseen() {
    let catalog = Catalog::default();
    let sql = "CREATE DOMAIN size AS INTEGER DEFAULT 7 CHECK (VALUE > 0)";
    let catalog = confined(&catalog, &catalog, sql);
    let (catalog, rows) = done(&catalog, "CREATE TABLE pet (id INTEGER, long size)");
    let column = catalog.table(rows).unwrap().columns().last().unwrap();

    let rules = column.rules().unwrap();
    let elsewhere = PropertyId::new(99);
    let moved = column.moved(elsewhere, catalog.mark());
    assert_ne!(rules, &rules.moved(elsewhere));
    assert_eq!(moved.rules(), Some(&rules.moved(elsewhere)));

    assert!(column.filling().is_some());
    let unseen = column.unseen();
    assert_eq!(unseen.domain(), column.domain());
    assert!(unseen.filling().is_none(), "{unseen:?}");
}

#[test]
fn a_domain_has_the_labels_that_its_type_has_by_now() {
    let labelled = |labels: &[&str]| {
        let labels: Vec<_> = labels.iter().map(ToString::to_string).collect();
        Catalog::default().enumerate(&name("mood"), &labels)
    };
    let [earlier, now] = [labelled(&["ok"]), labelled(&["ok", "sad"])].map(Result::unwrap);
    let sql = "CREATE DOMAIN calm AS mood";
    let of = |catalog: &Catalog| {
        let (_, domain) = catalog.domains().get(&name("calm")).unwrap();
        domain.kind().clone()
    };
    let known = of(&confined(&now, &now, sql));
    assert_ne!(of(&confined(&earlier, &earlier, sql)), known);
    assert_eq!(of(&confined(&now, &earlier, sql)), known);
}

#[test]
fn an_alteration_says_what_rows_come_to_have_if_not_the_same() {
    let (catalog, _) = done(&Catalog::default(), PERSON);
    let altered = |using: &str| {
        let sql = format!("ALTER TABLE person ALTER COLUMN age TYPE INTEGER {using}");
        let (change, _) = defined(&catalog, &sql);
        let TableChange::Alter(_, alteration) = change else {
            panic!("{sql} alters nothing");
        };
        alteration.is_worked()
    };
    assert!(altered("USING age + 1"));
    assert!(!altered(""));
}
