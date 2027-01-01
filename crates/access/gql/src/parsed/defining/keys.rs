//! The keys and the indexes that a statement declares, and what they are called
//! where it does not say.

use leaph_gql::ast::NullOrder;
use leaph_gql::value::vector::Distance;
use leaph_sql::schema::{
    AdoptIndex, Adopted, Checked, Constraint, Contents as Stated, CreateIndex, Direction as Way,
    IndexColumn, IndexKey, Method, Nulls as Alike, Rule, Uniqueness,
};
use oleaph_data::{Likeness, Reading, Shape};

use super::column::{dimensions, has_contents, has_documents, is_text};
use super::conditions::clause;
use super::{Unmade, beside, free, name, refused};
use crate::catalog::Catalog;
use crate::catalog::index::by::{By, Direction, Nulls, Sorted};
use crate::catalog::index::{Contents, End, Finds, Index, Phase, Sharing};
use crate::catalog::name::Name;
use crate::catalog::source::Clause;
use crate::catalog::source::called;
use crate::catalog::table::constraint::key::{Key, Rank};
use crate::catalog::table::{Column, Rows, Undeclared};
use crate::parsed::indexing::{IndexChange, Key as Part, Labeled, Wanted};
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
            if !keys.iter().any(|held: &Key| held.is_as(&key)) {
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
            Rule::Unique(columns, Alike::Distinct) => (columns, Rank::Unique),
            Rule::Unique(columns, Alike::Alike) => (columns, Rank::Alone),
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
        // What is beside the key saves a look at the row where keys are kept without
        // it. Here they are looked up as others are, so that it only has to be there.
        for named in constraint.included() {
            let beside = column(self.columns, &name(named)?, self.catalog);
            let _: &Column = beside.ok_or_else(|| refused("a key beside no column"))?;
        }
        let of_all = || [columns, constraint.included()].concat().join("_");
        let called = match (constraint.name(), rank) {
            (Some(called), _) => beside(&self.table, called, self.catalog)?,
            (None, Rank::Primary) => self.free("", "pkey", &by)?,
            (None, Rank::Unique | Rank::Alone) => self.free(&of_all(), "key", &by)?,
        };
        Ok(Key::new(called, by, rank))
    }

    /// The key that `adopt` makes of an index, and what that is called.
    pub(super) fn adopted(&self, adopt: &AdoptIndex) -> Result<(Key, Name), Unmade> {
        let index = beside(&self.table, adopt.index(), self.catalog)?;
        let found = self.catalog.index_named(&index);
        let found = found.filter(|(_, found)| found.carriers() == self.rows.carriers());
        let Some((_, found)) = found else {
            return Err(Undeclared::NoIndex(index).into());
        };
        let rank = match (adopt.key(), found.sharing()) {
            (Adopted::Primary, Sharing::One | Sharing::Alone) => Rank::Primary,
            (Adopted::Unique, Sharing::One) => Rank::Unique,
            (Adopted::Unique, Sharing::Alone) => Rank::Alone,
            _ => return Err(refused("a key of an index that is not unique").into()),
        };
        if self.held.iter().any(|key| *key.name() == index) {
            return Err(Undeclared::KeyExists(index).into());
        }
        let by = found.plain();
        let by = by.ok_or_else(|| refused("a key of an index of some rows or expressions"))?;
        let ascending = by.properties().map(Sorted::from);
        if !ascending.eq(by.sorted().iter().copied()) {
            return Err(refused("a key of an index in another order").into());
        }
        let called = match adopt.name() {
            Some(called) => beside(&self.table, called, self.catalog)?,
            None => index.clone(),
        };
        Ok((Key::new(called, by, rank), index))
    }

    /// The first name for what goes `by` some `columns` that nothing else has.
    /// If someone began to make it, that is what it has.
    fn free(&self, columns: &str, end: &str, by: &By) -> Result<Name, Refused> {
        let among = |index: &Index| {
            index.carriers() == self.rows.carriers()
                && index.sharing() != Sharing::Many
                && index.plain().is_some_and(|own| own.is_as(by))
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

/// How the index that `create` declares of the table of `rows` comes to be.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
pub(super) fn index(
    create: &CreateIndex,
    (rows, columns): (Rows, &[Column]),
    catalog: &Catalog,
) -> Result<Result<IndexChange, Undeclared>, Refused> {
    let table = catalog.called(rows);
    let finds = match (create.method(), create.uniqueness()) {
        (Method::Words, _) => Finds::Read(Reading::Words),
        (Method::Nearest(distance), _) => {
            match nearest(create.columns(), distance, (columns, catalog))? {
                Ok(reading) => Finds::Read(reading),
                Err(undeclared) => return Ok(Err(undeclared)),
            }
        }
        (Method::Contents, _) => Finds::Contents(contents(create.columns(), (columns, catalog))?),
        (_, Uniqueness::Unique(Alike::Distinct)) => Finds::Values(Sharing::One),
        (_, Uniqueness::Unique(Alike::Alike)) => Finds::Values(Sharing::Alone),
        _ => Finds::Values(Sharing::Many),
    };
    let (of, own) = labeled(rows, &table, create.columns())?;
    if own.is_empty() {
        return Err(refused(
            "an index of the ends of edges, which are found by them as it is",
        ));
    }
    if matches!(finds, Finds::Contents(_)) && matches!(of, Labeled::EdgesAt(..)) {
        return Err(refused(
            "an index of the contents of the edges of each node",
        ));
    }
    if finds == Finds::Read(Reading::Words) && !matches!(of, Labeled::Nodes(_)) {
        return Err(refused("an index of the words of edges"));
    }
    if matches!(finds, Finds::Read(Reading::Vector(_))) && !matches!(of, Labeled::Nodes(_)) {
        return Err(refused("an index of the vectors of edges"));
    }
    if matches!(of, Labeled::EdgesAt(..)) && finds != Finds::Values(Sharing::Many) {
        return Err(refused("a unique index of the edges of each node"));
    }
    let mut by = Vec::new();
    for written in own {
        let key = match written.key() {
            IndexKey::Computed(formula) => Part::Computed(clause(formula, catalog)?),
            _ => match plain(written, (columns, finds), catalog)? {
                Ok(property) => Part::Property(property),
                Err(undeclared) => return Ok(Err(undeclared)),
            },
        };
        if by.iter().any(|other: &Wanted| other.key == key) {
            return Err(refused("an index that goes twice by the same"));
        }
        let (direction, nulls) = sorted(written);
        by.push(Wanted {
            key,
            direction,
            nulls,
        });
    }
    let others = match included((create, finds), (columns, &by), catalog)? {
        Ok(others) => others,
        Err(undeclared) => return Ok(Err(undeclared)),
    };
    let only = create.condition();
    let only = only.map(|formula| clause(formula, catalog)).transpose()?;
    let called = if let Some(called) = create.name() {
        beside(&table, called, catalog)?
    } else {
        let named = create.columns().iter().map(called_by);
        let named = apart(named.chain(create.included().iter().map(String::as_str)));
        let among = |index: &Index| {
            let parts = index.by().parts().cloned().map(Some);
            let wanted = by.iter().map(|by| Some(by.sorted(catalog)?.part));
            of.carriers(catalog) == Some(index.carriers())
                && index.finds() == finds
                && index.phase() == Phase::Building
                && index.among(Clause::clone) == only
                && parts.eq(wanted)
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
        beside: others,
        only,
        finds,
        otherwise: super::existing(create.existing()),
    }))
}

/// How an index reads the vectors in the one column that is `written`, to find those that
/// are nearest by `distance`.
fn nearest(
    written: &[IndexColumn],
    distance: Distance,
    (columns, catalog): (&[Column], &Catalog),
) -> Result<Result<Reading, Undeclared>, Refused> {
    let likeness = match distance {
        Distance::Euclidean => Likeness::Euclidean,
        Distance::NegativeInner => Likeness::Dot,
        Distance::Cosine => Likeness::Cosine,
        Distance::Taxicab => return Err(refused("an index with vector_l1_ops")),
    };
    let property = written.iter().find_map(named);
    let property = name(property.ok_or_else(|| refused("an index of this"))?)?;
    let Some(column) = column(columns, &property, catalog) else {
        return Ok(Err(Undeclared::NoColumn(property)));
    };
    let dimensions = dimensions(column.kind()).map_err(refused)?;
    let dimensions = u16::try_from(dimensions).ok();
    let shape = dimensions.and_then(|dimensions| Shape::new(dimensions, likeness));
    let shape = shape.ok_or_else(|| refused("an index of vectors of so many numbers"))?;
    Ok(Ok(Reading::Vector(shape)))
}

/// What an index of the contents of the `written` has of documents, which is the same for
/// all of them. Arrays have none, so that one of these says nothing of it.
fn contents(
    written: &[IndexColumn],
    (columns, catalog): (&[Column], &Catalog),
) -> Result<Contents, Refused> {
    let is_array = |of: &&IndexColumn| {
        let property = named(of).and_then(|property| name(property).ok());
        let column = property.and_then(|property| column(columns, &property, catalog));
        column.is_some_and(|column| !has_documents(column.kind()))
    };
    let (arrays, documents): (Vec<_>, Vec<_>) = written.iter().partition(is_array);
    if arrays.iter().any(|of| of.contents() == Stated::Valued) {
        return Err(refused("jsonb_path_ops for a column of no documents"));
    }
    let is = |wanted| documents.iter().any(|of| of.contents() == wanted);
    match [Stated::Keyed, Stated::Valued].map(is) {
        [_, false] => Ok(Contents::Keyed),
        [false, true] => Ok(Contents::Valued),
        [true, true] => Err(refused("jsonb_path_ops for some of the columns alone")),
    }
}

/// The one of `columns` that `written` names, by its name.
fn plain(
    written: &IndexColumn,
    (columns, finds): (&[Column], Finds),
    catalog: &Catalog,
) -> Result<Result<Name, Undeclared>, Refused> {
    let unread = || refused("an index of this");
    let property = name(named(written).ok_or_else(unread)?)?;
    match column(columns, &property, catalog) {
        None => Ok(Err(Undeclared::NoColumn(property))),
        Some(column) if matches!(finds, Finds::Contents(_)) => {
            if has_contents(column.kind()) {
                Ok(Ok(property))
            } else {
                Err(refused("an index of the contents of a column of this type"))
            }
        }
        // It was seen to be one of these.
        Some(_) if matches!(finds, Finds::Read(Reading::Vector(_))) => Ok(Ok(property)),
        Some(column) if has_documents(column.kind()) => {
            Err(refused("an index of a column of this type"))
        }
        Some(column) if finds == Finds::Read(Reading::Words) && !is_text(column.kind()) => {
            Err(refused("an index of the words of a column of no texts"))
        }
        Some(_) => Ok(Ok(property)),
    }
}

/// Those of `columns` that the index that `create` declares is to keep besides what
/// it goes `by`, by their names. One that `finds` values has nothing of them, as
/// whoever finds a row reads the others there: they may be of any type, and one that is
/// named again is left out.
fn included(
    (create, finds): (&CreateIndex, Finds),
    (columns, by): (&[Column], &[Wanted]),
    catalog: &Catalog,
) -> Result<Result<Vec<Name>, Undeclared>, Refused> {
    let mut beside = Vec::new();
    for written in create.included() {
        let property = name(written)?;
        match column(columns, &property, catalog) {
            None => return Ok(Err(Undeclared::NoColumn(property))),
            Some(column) if matches!(finds, Finds::Read(_)) && has_documents(column.kind()) => {
                return Err(refused("an index that includes a column of this type"));
            }
            Some(_) => {}
        }
        let is_by = by
            .iter()
            .any(|by| by.key == Part::Property(property.clone()));
        if is_by || beside.contains(&property) {
            if !matches!(finds, Finds::Read(_)) {
                continue;
            }
            return Err(refused("an index that includes a column twice"));
        }
        beside.push(property);
    }
    Ok(Ok(beside))
}

/// The column that `column` is, unless it is computed.
fn named(column: &IndexColumn) -> Option<&str> {
    if let IndexKey::Column(name) = column.key() {
        Some(name)
    } else {
        None
    }
}

/// What an index is called by for `column`, as `PostgreSQL` has it: the function
/// that it calls if that is all that is computed.
fn called_by(column: &IndexColumn) -> &str {
    match column.key() {
        IndexKey::Column(name) => name,
        IndexKey::Computed(formula) => called(formula.written()),
        _ => "expr",
    }
}

/// `names`, each that is there before with a number after it, as `PostgreSQL` tells
/// them apart in the name of an index.
fn apart<'n>(names: impl Iterator<Item = &'n str>) -> Vec<String> {
    let mut apart: Vec<String> = Vec::new();
    for name in names {
        let numbered = (1..=u16::MAX).map(|number| format!("{name}{number}"));
        let mut tried = std::iter::once(name.to_owned()).chain(numbered);
        apart.extend(tried.find(|other| !apart.contains(other)));
    }
    apart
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
        let end = ENDS.iter().find(|(name, _)| named(column) == Some(*name));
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
