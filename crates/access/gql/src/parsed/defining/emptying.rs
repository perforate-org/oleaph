//! What `TRUNCATE` has go.

use std::collections::BTreeSet;

use leaph_sql::schema::{Numbering, Truncate};

use super::{TableChange, Unmade, absent, dependents, is_changed_by_hand, name};
use crate::catalog::Catalog;
use crate::catalog::table::sequence::Separate;
use crate::catalog::table::undeclared::{Reliance, Sort, Thing};
use crate::catalog::table::{Column, Rows, Table, Undeclared};
use crate::parsed::indexing::Dependents;

/// What `truncate` makes, by the numbers of `catalog`.
///
/// Whatever has something of a table that goes is to go too, for nobody looks
/// at each of its rows: the edges of a vertex, and rows that name others.
pub(super) fn made(truncate: &Truncate, catalog: &Catalog) -> Result<TableChange, Unmade> {
    let mut emptied = named(truncate, catalog)?;
    let goes_too = dependents(truncate.dependents()) == Dependents::Go;
    while let Some(needing) = needing(&emptied, catalog) {
        if !goes_too {
            return Err(needing.why.into());
        }
        let _new = emptied.insert(needing.rows);
    }
    let restarted = if truncate.numbers() == Numbering::Restart {
        let tables = emptied.iter().map(|rows| (*rows, catalog.table(*rows)));
        let columns = tables.flat_map(|(rows, table)| {
            let columns = table.into_iter().flat_map(Table::columns);
            columns.filter_map(move |column: &Column| column.sequence(rows))
        });
        let separate = catalog.separate().map(|(_, separate)| separate);
        let owned = separate.filter(|separate| {
            let owner = separate.owner();
            owner.is_some_and(|(rows, _)| emptied.contains(&rows))
        });
        columns.chain(owned.map(Separate::sequence)).collect()
    } else {
        Vec::new()
    };
    Ok(TableChange::Empty(emptied, restarted))
}

/// The tables that `truncate` names, by the numbers of `catalog`.
fn named(truncate: &Truncate, catalog: &Catalog) -> Result<BTreeSet<Rows>, Unmade> {
    let rows = truncate.tables().iter().map(|table| {
        let table = name(table)?;
        let rows = catalog.rows_called(&table);
        let Some(rows) = rows else {
            return Err(absent(table, catalog)?.into());
        };
        is_changed_by_hand(rows, catalog)?;
        Ok(rows)
    });
    rows.collect()
}

/// The tables that need those which `truncate` names, each after what it needs.
pub(super) fn needs(truncate: &Truncate, catalog: &Catalog) -> Vec<Reliance> {
    let mut emptied = named(truncate, catalog).unwrap_or_default();
    let mut needs = Vec::new();
    while let Some(needing) = needing(&emptied, catalog) {
        let _new = emptied.insert(needing.rows);
        let [what, on] =
            [needing.rows, needing.on].map(|rows| Thing::Whole(Sort::Table, catalog.called(rows)));
        needs.push(Reliance::new(what, on));
    }
    needs
}

/// A table whose rows cannot do without those of another.
struct Needing {
    rows: Rows,
    on: Rows,
    why: Undeclared,
}

/// A table that is not among `emptied` whose rows cannot do without those.
fn needing(emptied: &BTreeSet<Rows>, catalog: &Catalog) -> Option<Needing> {
    let mut tables = catalog.each_table();
    tables.find_map(|(rows, table)| {
        if emptied.contains(&rows) {
            return None;
        }
        let mut references = table.references().iter();
        let named = references.find(|reference| emptied.contains(&Rows::Nodes(reference.to())));
        let named = named.map(|named| {
            let why = Undeclared::Referred(rows, named.name().clone());
            (Rows::Nodes(named.to()), why)
        });
        let mut anchors = table.anchors().map(Rows::Nodes);
        let anchor = anchors.find(|anchor| emptied.contains(anchor));
        let anchored = anchor.map(|on| (on, Undeclared::Needed(catalog.called(rows))));
        let (on, why) = named.or(anchored)?;
        Some(Needing { rows, on, why })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::table::alteration::tests::{KNOWS, PERSON, counting, done};
    use crate::parsed::{Parsed, Unfit};
    use crate::{Definition, Text};

    /// What `sql` has go from the tables of `catalog`.
    fn emptied(catalog: &Catalog, sql: &str) -> TableChange {
        let Err(Unfit::Defining(defining)) = Parsed::of(&Text::sql(sql)) else {
            panic!("{sql} declares nothing");
        };
        let definition = Definition::of(&defining, catalog).unwrap();
        let piece = definition.pieces().next().unwrap();
        piece.change(catalog).unwrap()
    }

    #[test]
    fn what_needs_the_rows_goes_too_or_nothing_does() {
        let (catalog, person) = done(&Catalog::default(), PERSON);
        let (catalog, knows) = done(&catalog, KNOWS);
        let pets = "CREATE TABLE pet (id SERIAL PRIMARY KEY, \
                   owner INTEGER CONSTRAINT mine REFERENCES person)";
        let (catalog, pet) = done(&catalog, pets);
        let label = |text: &str| crate::Name::new(text).unwrap();
        let held = |sql: &str| {
            let TableChange::Astray(why, _) = emptied(&catalog, sql) else {
                panic!("{sql} is carried out");
            };
            why
        };
        assert_eq!(
            held("TRUNCATE person, pet"),
            Undeclared::Needed(label("knows"))
        );
        assert_eq!(
            held("TRUNCATE person, knows"),
            Undeclared::Referred(pet, label("mine"))
        );
        let gone = |sql: &str| {
            let TableChange::Empty(tables, restarted) = emptied(&catalog, sql) else {
                panic!("{sql} empties nothing");
            };
            (tables, restarted.len())
        };
        let all = BTreeSet::from([person, knows, pet]);
        assert_eq!(gone("TRUNCATE person CASCADE"), (all.clone(), 0));
        let anew = "TRUNCATE person RESTART IDENTITY CASCADE";
        assert_eq!(gone(anew), (all, 1));
        let owned = counting(&catalog, "CREATE SEQUENCE its OWNED BY person.age");
        let owned = counting(&owned, "CREATE SEQUENCE alone");
        let its = owned.sequence("its").unwrap();
        let TableChange::Empty(_, restarted) = emptied(&owned, anew) else {
            panic!("{anew} empties nothing");
        };
        assert_eq!(restarted.len(), 2);
        assert!(
            restarted.contains(&its),
            "a sequence that goes with a column"
        );
        assert_eq!(gone("TRUNCATE pet"), (BTreeSet::from([pet]), 0));
    }
}
