//! The keys and the indexes that a statement declares, and what they are called
//! where it does not say.

use leaph_gql::ast::NullOrder;
use leaph_sql::schema::{
    Checked, Constraint, CreateIndex, Direction as Way, IndexColumn, Method, Rule, Uniqueness,
};

use super::column::{has_documents, is_text};
use super::{name, refused};
use crate::catalog::Catalog;
use crate::catalog::index::by::{By, Direction, Nulls, Sorted};
use crate::catalog::index::{End, Finds, Index, Sharing};
use crate::catalog::name::Name;
use crate::catalog::table::key::{Key, Rank};
use crate::catalog::table::{Column, Rows, Undeclared};
use crate::parsed::indexing::{IndexChange, Labeled, Wanted};
use crate::plan::lower::Refused;

/// What the ends of an edge are called among the columns of its table.
const ENDS: [(&str, End); 2] = [("src", End::From), ("dst", End::To)];

/// Someone who declares keys of the table of some rows.
pub(super) struct Keys<'c> {
    catalog: &'c Catalog,
    rows: Rows,
    /// What the table is called.
    table: Name,
    /// The columns that it has or is to have.
    columns: &'c [Column],
    /// Those that there are.
    held: Vec<Key>,
}

impl<'c> Keys<'c> {
    /// One of the table of `rows`, which has `columns`, and `held` already.
    pub(super) fn new(
        catalog: &'c Catalog,
        rows: Rows,
        (columns, held): (&'c [Column], &[Key]),
    ) -> Self {
        Self {
            catalog,
            rows,
            table: catalog.called(rows),
            columns,
            held: held.to_vec(),
        }
    }

    /// The keys that `constraints` declare, but for how rows name others: the
    /// primary one first, and none for what another sees to.
    pub(super) fn all(mut self, constraints: &[Constraint]) -> Result<Vec<Key>, Refused> {
        let mut keys = Vec::new();
        let is_primary = |constraint: &&Constraint| matches!(constraint.rule(), Rule::Primary(_));
        let first = constraints.iter().filter(is_primary);
        let is_other = |one: &&Constraint| {
            let is_not = matches!(
                one.rule(),
                Rule::Primary(_) | Rule::References(_) | Rule::Check(_)
            );
            !is_not
        };
        let others = constraints.iter().filter(is_other);
        for constraint in first.chain(others) {
            let key = self.key(constraint)?;
            let is_same = |held: &Key| held.by().is_as(key.by());
            if !keys.iter().any(is_same) {
                self.held.push(key.clone());
                keys.push(key);
            }
        }
        Ok(keys)
    }

    /// The key that `constraint` declares.
    pub(super) fn key(&self, constraint: &Constraint) -> Result<Key, Refused> {
        let (columns, rank) = match constraint.rule() {
            Rule::Primary(columns) => (columns, Rank::Primary),
            Rule::Unique(columns) => (columns, Rank::Unique),
            Rule::References(_) | Rule::Check(_) | _ => return Err(refused("this constraint")),
        };
        if constraint.checked() != Checked::Each {
            return Err(refused("a key that is checked when a transaction commits"));
        }
        let sorted = columns.iter().map(|named| {
            let column = column(self.columns, &name(named)?, self.catalog);
            let column = column.ok_or_else(|| refused("a key of no column"))?;
            if has_documents(column.kind()) {
                return Err(refused("a key of this type"));
            }
            Ok(Sorted::from(column.property()))
        });
        let by = By::new(sorted.collect::<Result<Vec<_>, _>>()?);
        let by = by.map_err(|error| refused(&error.to_string()))?;
        let called = match (constraint.name(), rank) {
            (Some(called), _) => name(called)?,
            (None, Rank::Primary) => self.free("", "pkey", &by)?,
            (None, Rank::Unique) => self.free(&columns.join("_"), "key", &by)?,
        };
        Ok(Key::new(called, by, rank))
    }

    /// The first name for what goes `by` some `columns` that nothing else has.
    /// If someone began to make it, that is what it has.
    fn free(&self, columns: &str, end: &str, by: &By) -> Result<Name, Refused> {
        let among = |index: &Index| {
            index.carriers() == self.rows.carriers()
                && index.sharing() == Sharing::One
                && index.by().is_as(by)
        };
        let is_taken = |name: &Name| {
            let index = self.catalog.index_named(name);
            index.is_some_and(|(_, index)| !among(index))
                || self.held.iter().any(|key| key.name() == name)
        };
        free(&[self.table.as_str(), columns, end], is_taken)
    }
}

/// The one of `columns` that `catalog` calls `name`.
pub(super) fn column<'c>(
    columns: &'c [Column],
    name: &Name,
    catalog: &Catalog,
) -> Option<&'c Column> {
    let property = catalog.property(name)?;
    columns.iter().find(|column| column.property() == property)
}

/// The first of the names made of `parts` of which `is_taken` does not hold.
pub(super) fn free(parts: &[&str], is_taken: impl Fn(&Name) -> bool) -> Result<Name, Refused> {
    let parts: Vec<_> = parts
        .iter()
        .copied()
        .filter(|part| !part.is_empty())
        .collect();
    let base = parts.join("_");
    let numbered = (1..=u16::MAX).map(|number| format!("{base}{number}"));
    for text in std::iter::once(base.clone()).chain(numbered) {
        let name = name(&text)?;
        if !is_taken(&name) {
            return Ok(name);
        }
    }
    Err(refused("one more index of these columns"))
}

/// How the index that `create` declares of the table of `rows` comes to be.
pub(super) fn index(
    create: &CreateIndex,
    (rows, columns): (Rows, &[Column]),
    catalog: &Catalog,
) -> Result<Result<IndexChange, Undeclared>, Refused> {
    let table = catalog.called(rows);
    let finds = match (create.method(), create.uniqueness()) {
        (Method::Words, _) => Finds::Words,
        (_, Uniqueness::Unique) => Finds::Values(Sharing::One),
        _ => Finds::Values(Sharing::Many),
    };
    let (of, own) = labeled(rows, &table, create.columns())?;
    if own.is_empty() {
        return Err(refused(
            "an index of the ends of edges, which are found by them as it is",
        ));
    }
    if finds == Finds::Words && !matches!(of, Labeled::Nodes(_)) {
        return Err(refused("an index of the words of edges"));
    }
    if matches!(of, Labeled::EdgesAt(..)) && finds == Finds::Values(Sharing::One) {
        return Err(refused("a unique index of the edges of each node"));
    }
    let mut by = Vec::new();
    for written in own {
        let property = name(written.name())?;
        match column(columns, &property, catalog) {
            None => return Ok(Err(Undeclared::NoColumn(property))),
            Some(column) if has_documents(column.kind()) => {
                return Err(refused("an index of a column of this type"));
            }
            Some(column) if finds == Finds::Words && !is_text(column.kind()) => {
                return Err(refused("an index of the words of a column of no texts"));
            }
            Some(_) => {}
        }
        if by.iter().any(|other: &Wanted| other.property == property) {
            return Err(refused("an index that goes twice by a column"));
        }
        let (direction, nulls) = sorted(written);
        by.push(Wanted {
            property,
            direction,
            nulls,
        });
    }
    let mut beside = Vec::new();
    for written in create.included() {
        let property = name(written)?;
        match column(columns, &property, catalog) {
            None => return Ok(Err(Undeclared::NoColumn(property))),
            Some(column) if has_documents(column.kind()) => {
                return Err(refused("an index that includes a column of this type"));
            }
            Some(_) => {}
        }
        let mut by = by.iter().map(|by| &by.property).chain(&beside);
        if by.any(|other| *other == property) {
            return Err(refused("an index that includes a column twice"));
        }
        beside.push(property);
    }
    let called = if let Some(called) = create.name() {
        name(called)?
    } else {
        let named = create.columns().iter().map(IndexColumn::name);
        let named: Vec<_> = named
            .chain(create.included().iter().map(String::as_str))
            .collect();
        let among = |index: &Index| {
            let properties = index.by().properties().map(Some);
            of.carriers(catalog) == Some(index.carriers())
                && index.finds() == finds
                && properties.eq(by.iter().map(|by| catalog.property(&by.property)))
        };
        let is_taken = |name: &Name| {
            let index = catalog.index_named(name);
            index.is_some_and(|(_, index)| !among(index))
        };
        free(&[table.as_str(), &named.join("_"), "idx"], is_taken)?
    };
    Ok(Ok(IndexChange::Make {
        name: called,
        of,
        by,
        beside,
        finds,
        otherwise: super::existing(create.existing()),
    }))
}

/// What an index of `columns` of the table of `rows`, called `table`, is of, and
/// those that it goes by: one that begins with an end of the edges has those of
/// each vertex by themselves.
fn labeled<'w>(
    rows: Rows,
    table: &Name,
    columns: &'w [IndexColumn],
) -> Result<(Labeled, &'w [IndexColumn]), Refused> {
    let end = |column: &IndexColumn| {
        let end = ENDS.iter().find(|(name, _)| *name == column.name());
        end.map(|(_, end)| *end)
    };
    if let Rows::Nodes(_) = rows {
        return Ok((Labeled::Nodes(table.clone()), columns));
    }
    let (of, own) = match columns.split_first() {
        Some((first, own)) if let Some(end) = end(first) => {
            (Labeled::EdgesAt(end, table.clone()), own)
        }
        _ => (Labeled::Edges(table.clone()), columns),
    };
    if own.len() > 1 && own.iter().any(|column| end(column).is_some()) {
        return Err(refused(
            "an index with an end of the edges after another column",
        ));
    }
    let is_ends = own.iter().all(|column| end(column).is_some());
    Ok((of, if is_ends { &[] } else { own }))
}

/// Which way round `column` is to be read: without a word of it, the way that
/// `PostgreSQL` has it.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
const fn sorted(column: &IndexColumn) -> (Direction, Nulls) {
    let direction = match column.direction() {
        Way::Descending => Direction::Descending,
        _ => Direction::Ascending,
    };
    let nulls = match (column.nulls(), direction) {
        (Some(NullOrder::First), _) | (None, Direction::Descending) => Nulls::First,
        (Some(NullOrder::Last), _) | (None, Direction::Ascending) => Nulls::Last,
    };
    (direction, nulls)
}
