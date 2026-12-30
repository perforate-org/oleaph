//! The statements that declare tables, change them and drop them.

mod column;
mod comments;
mod conditions;
mod emptying;
mod keys;
mod references;
pub(crate) mod renames;
mod sequences;
pub(crate) mod types;
mod views;

use std::collections::BTreeSet;

use leaph_sql::schema::{
    AlterTable, ColumnChange, Dependents as Needing, Dropped, Mode, OnDelete, OnExisting,
    OnMissing, Part, Rule, SchemaChange, Shape, Table as Declared, TableChange as Altered,
};
use leaph_sql::{Lowered, SqlError, Verb};

use self::conditions::Requiring;
use self::keys::Keys;
use self::references::Referring;
use self::renames::Renaming;
use self::types::Relabelling;
use super::Unfit;
use super::indexing::{Dependents, IndexChange, Otherwise};
use super::tables::Named as Schema;
use super::views::by;
use crate::catalog::layout::{Layout, Unlaid};
use crate::catalog::name::Name;
use crate::catalog::table::alteration::Alteration;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::condition::Condition;
use crate::catalog::table::key::Key;
use crate::catalog::table::reference::Reference;
use crate::catalog::table::rows::Owner;
use crate::catalog::table::sequence::{Separate, Sequence};
use crate::catalog::table::view::{Instead, Virtual};
use crate::catalog::table::{Column, More, Openness, Orphan, Rows, Storage, Table, Undeclared};
use crate::catalog::{Catalog, Named};
use crate::plan::lower::Refused;

/// A statement that parsed, which declares something.
#[derive(Debug)]
pub struct Defining {
    text: Box<str>,
    parsed: Box<leaph_sql::Parsed>,
}

/// What a statement declares, by names: what it means is for a catalog to
/// say that has all of [`Self::names`].
#[derive(Debug, Clone, PartialEq)]
pub struct Definition(SchemaChange);

/// One of the changes that a statement declares, each of what the ones before
/// it come to.
#[derive(Debug, Clone, Copy)]
pub struct Piece<'a> {
    whole: &'a SchemaChange,
    /// Which change of a table it is, if it is one.
    place: usize,
}

/// How a statement is carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Pace {
    /// Step by step, while everyone reads and writes on.
    Staged,
    /// All at one moment: in between nobody could make sense of it.
    AtOnce,
}

/// What is to become of a table, or of a sequence, by the numbers of a catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever makes them has to know all"
)]
pub enum TableChange {
    /// There is to be one.
    Make(Rows, Table, Otherwise),
    /// It is to have one more column, and more of it.
    Widen(Rows, Column, More, Otherwise),
    /// It is to have a column less.
    Narrow(Rows, Column, Dependents, Otherwise),
    /// One of its columns is to be another.
    Alter(Rows, Box<Alteration>),
    /// It is to have one more key.
    Bind(Rows, Key),
    /// Its rows are to name others by this as well.
    Refer(Rows, Reference),
    /// Its rows are to meet this as well.
    Require(Rows, Condition),
    /// It is to be without the key, the reference or the condition of this name.
    Unbind(Rows, Name, Dependents, Otherwise),
    /// There is to be none any more.
    Drop(Rows, Dependents, Otherwise),
    /// It is an index that comes or goes, of a table or not.
    Index(IndexChange),
    /// There is to be a sequence of this name by itself.
    Count(Name, Separate, Otherwise),
    /// The sequence of this name is to go with that column, or with none.
    Own(Name, Option<Owner>),
    /// The sequence is to go on with this number.
    Restart(Sequence, i64),
    /// There is to be no sequence of this name any more.
    Uncount(Name, Dependents, Otherwise),
    /// There is to be a view of this name, and one that is there does that.
    Show(Name, Box<Virtual>, Instead),
    /// There is to be no view of this name any more.
    Unshow(Name, Dependents, Otherwise),
    /// There is to be an enumerated type of this name, with these labels.
    Enumerate(Name, Vec<String>),
    /// An enumerated type is to have other labels, or another name.
    Relabel(Relabelling),
    /// There is to be no enumerated type of this name any more.
    Unenumerate(Name, Dependents, Otherwise),
    /// Something is to be called otherwise.
    Rename(Renaming),
    /// These tables are to have no rows any more, and those sequences to begin
    /// again.
    Empty(BTreeSet<Rows>, Vec<Sequence>),
    /// This is to be said of that, or nothing.
    Remark(Subject, Option<Box<str>>),
    /// It is of something that is not there.
    Astray(Undeclared, Otherwise),
}

/// Why a statement comes to no change.
enum Unmade {
    /// It means nothing, or is not done here.
    Unfit(Unfit),
    /// It is of something that is not there.
    Astray(Undeclared),
}

impl From<Refused> for Unmade {
    fn from(refused: Refused) -> Self {
        Self::Unfit(refused.into())
    }
}

impl From<Unfit> for Unmade {
    fn from(unfit: Unfit) -> Self {
        Self::Unfit(unfit)
    }
}

impl From<Undeclared> for Unmade {
    fn from(undeclared: Undeclared) -> Self {
        Self::Astray(undeclared)
    }
}

impl TableChange {
    /// Whether it takes the table of `rows` away.
    #[must_use]
    pub fn is_of_table(&self, rows: Rows) -> bool {
        matches!(self, Self::Drop(gone, ..) if *gone == rows)
    }

    /// Whether it has to be made before another that is refused for `why`: it takes away what
    /// needs that, by the names of `catalog`.
    #[must_use]
    pub fn goes_first(&self, why: &Undeclared, catalog: &Catalog) -> bool {
        match (self, why) {
            (Self::Unshow(gone, ..), Undeclared::Viewed(name)) => gone.is_same(name),
            (Self::Drop(gone, ..), Undeclared::Needed(name)) => {
                catalog.rows_called(name) == Some(*gone)
            }
            _ => false,
        }
    }

    /// What becomes of the references that need what is to go.
    #[must_use]
    pub const fn dependents(&self) -> Dependents {
        match self {
            Self::Narrow(_, _, dependents, _)
            | Self::Unbind(_, _, dependents, _)
            | Self::Drop(_, dependents, _)
            | Self::Uncount(_, dependents, _)
            | Self::Unshow(_, dependents, _)
            | Self::Unenumerate(_, dependents, _) => *dependents,
            Self::Make(..)
            | Self::Widen(..)
            | Self::Alter(..)
            | Self::Bind(..)
            | Self::Refer(..)
            | Self::Require(..)
            | Self::Index(_)
            | Self::Count(..)
            | Self::Own(..)
            | Self::Restart(..)
            | Self::Show(..)
            | Self::Enumerate(..)
            | Self::Relabel(_)
            | Self::Rename(_)
            | Self::Empty(..)
            | Self::Remark(..)
            | Self::Astray(..) => Dependents::Hold,
        }
    }
}

impl Defining {
    /// `text`, which [reads](read) as `parsed`, if that declares anything.
    pub(super) fn new(text: &str, parsed: Box<leaph_sql::Parsed>) -> Self {
        let text = text.into();
        Self { text, parsed }
    }

    /// What kind of statement it is.
    #[must_use]
    pub fn verb(&self) -> Verb {
        self.parsed.verb()
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
impl Definition {
    /// What `defining` declares, where the names there are be those in
    /// `catalog`.
    ///
    /// # Errors
    ///
    /// [`SqlError`].
    pub fn of(defining: &Defining, catalog: &Catalog) -> Result<Self, SqlError> {
        // What it means may be for the enumerated types of the catalog to say.
        let mut types = defining.parsed.mentions().types();
        let opened = types.next().map(|_| by(&defining.text, catalog));
        let opened = opened.transpose()?;
        let parsed = opened.as_ref().unwrap_or(&defining.parsed);
        if let Lowered::Schema(change) = parsed.lower(&Schema::new(catalog))? {
            Ok(Self(change))
        } else {
            Err(SqlError::SchemaStatement)
        }
    }

    /// The names that are to have numbers first.
    ///
    /// # Errors
    ///
    /// [`Refused`] for one that is too long.
    pub fn names(&self) -> Result<Vec<Named>, Refused> {
        let mut names = Vec::new();
        match &self.0 {
            SchemaChange::CreateTable(table) => {
                let name = name(table.name())?;
                if let Shape::Edge(edge) = table.shape() {
                    let pairs = edge.connections().iter();
                    let ends = pairs.flat_map(|pair| [pair.from(), pair.to()]);
                    let ends = ends.map(|end| Ok(Named::NodeLabel(self::name(end)?)));
                    names = ends.collect::<Result<_, Refused>>()?;
                    names.push(Named::EdgeLabel(name));
                } else {
                    names.push(Named::NodeLabel(name));
                }
                for column in table.columns() {
                    names.push(Named::Property(self::name(column.name())?));
                }
            }
            SchemaChange::AlterTable(alter) => {
                let added = alter.changes().iter().filter_map(|change| match change {
                    Altered::AddColumn(add) => Some(add.column().name()),
                    _ => None,
                });
                let added = added.map(|added| Ok(Named::Property(name(added)?)));
                names = added.collect::<Result<_, Refused>>()?;
            }
            SchemaChange::Rename(rename) if matches!(rename.part(), Part::Column(_)) => {
                names.push(Named::Property(name(rename.to())?));
            }
            _ => {}
        }
        Ok(names)
    }

    /// How it is carried out.
    #[must_use]
    pub fn pace(&self) -> Pace {
        let is_whole = |change: &Altered| {
            let Altered::AlterColumn(column) = change else {
                return false;
            };
            let said = column.said();
            matches!(said, ColumnChange::Type(_) | ColumnChange::Restart(_))
        };
        match &self.0 {
            SchemaChange::AlterTable(alter) => match alter.changes() {
                [change] if !is_whole(change) => Pace::Staged,
                _ => Pace::AtOnce,
            },
            // All of them go, or none.
            SchemaChange::DropTable(drop) | SchemaChange::DropIndex(drop)
                if drop.names().len() == 1 =>
            {
                Pace::Staged
            }
            SchemaChange::DropTable(_)
            | SchemaChange::DropIndex(_)
            // What it counts begins or ends with the sequence itself.
            | SchemaChange::CreateSequence(_)
            | SchemaChange::AlterSequence(_)
            | SchemaChange::DropSequence(_)
            | SchemaChange::CreateView(_)
            | SchemaChange::DropView(_)
            | SchemaChange::CreateType(_)
            | SchemaChange::AlterType(_)
            | SchemaChange::DropType(_)
            | SchemaChange::Rename(_)
            | SchemaChange::Truncate(_)
            | SchemaChange::Comment(_) => Pace::AtOnce,
            _ => Pace::Staged,
        }
    }

    /// Its changes, in the order they are made.
    pub fn pieces(&self) -> impl Iterator<Item = Piece<'_>> {
        let count = match &self.0 {
            SchemaChange::AlterTable(alter) => alter.changes().len(),
            SchemaChange::AlterSequence(alter) => alter.changes().len(),
            SchemaChange::DropTable(drop)
            | SchemaChange::DropIndex(drop)
            | SchemaChange::DropSequence(drop)
            | SchemaChange::DropView(drop)
            | SchemaChange::DropType(drop) => drop.names().len(),
            _ => 1,
        };
        let whole = &self.0;
        (0..count).map(move |place| Piece { whole, place })
    }

    /// Those of its changes that are to go together, by the numbers of `catalog`: what a `DROP`
    /// of several things takes away, each once. None of them holds another. There are none when
    /// its [pieces](Self::pieces) are to be made one after another instead.
    ///
    /// # Errors
    ///
    /// [`Unfit`].
    pub fn together(&self, catalog: &Catalog) -> Result<Vec<TableChange>, Unfit> {
        let mut together = Vec::new();
        if matches!(
            self.0,
            SchemaChange::AlterTable(_) | SchemaChange::AlterSequence(_)
        ) || self.pieces().nth(1).is_none()
        {
            return Ok(together);
        }
        for piece in self.pieces() {
            let change = match piece.change(catalog)? {
                // What is there may have gone before its turn, when it was in the way.
                TableChange::Drop(rows, dependents, _) => {
                    TableChange::Drop(rows, dependents, Otherwise::Holds)
                }
                TableChange::Unshow(name, dependents, _) if catalog.view(&name).is_some() => {
                    TableChange::Unshow(name, dependents, Otherwise::Holds)
                }
                other => other,
            };
            if !together.contains(&change) {
                together.push(change);
            }
        }
        Ok(together)
    }
}

impl Piece<'_> {
    /// The change, by the numbers of `catalog`, which has all names.
    ///
    /// # Errors
    ///
    /// [`Unfit`].
    pub fn change(&self, catalog: &Catalog) -> Result<TableChange, Unfit> {
        match self.made(catalog) {
            Ok(change) => Ok(change),
            Err(Unmade::Astray(why)) => Ok(TableChange::Astray(why, Otherwise::Fails)),
            Err(Unmade::Unfit(unfit)) => Err(unfit),
        }
    }

    /// As [`Self::change`].
    fn made(&self, catalog: &Catalog) -> Result<TableChange, Unmade> {
        match self.whole {
            SchemaChange::CreateTable(table) => {
                let (rows, declared) = declared(table, catalog)?;
                let otherwise = existing(table.existing());
                Ok(TableChange::Make(rows, declared, otherwise))
            }
            SchemaChange::AlterTable(alter) => {
                let change = alter.changes().get(self.place);
                let change = change.ok_or_else(|| refused("a change of nothing"))?;
                altered((alter, change), catalog)
            }
            SchemaChange::DropTable(drop) => {
                let table = self.named(drop)?;
                let otherwise = missing(drop.missing());
                let rows = catalog.rows_called(&table);
                Ok(rows.map_or_else(
                    || TableChange::Astray(Undeclared::Missing(table), otherwise),
                    |rows| TableChange::Drop(rows, dependents(drop.dependents()), otherwise),
                ))
            }
            SchemaChange::CreateIndex(create) => {
                let table = name(create.table())?;
                let of = catalog.rows_called(&table);
                let Some((rows, of)) = of.and_then(|rows| Some((rows, catalog.table(rows)?)))
                else {
                    let missing = Undeclared::Missing(table);
                    return Ok(TableChange::Astray(missing, Otherwise::Fails));
                };
                let index = keys::index(create, (rows, of.columns()), catalog)?;
                Ok(TableChange::Index(index?))
            }
            SchemaChange::DropIndex(drop) => Ok(TableChange::Index(IndexChange::Drop {
                name: self.named(drop)?,
                finds: None,
                otherwise: missing(drop.missing()),
            })),
            SchemaChange::CreateSequence(create) => sequences::made(create, catalog),
            SchemaChange::AlterSequence(alter) => sequences::altered(alter, self.place, catalog),
            SchemaChange::DropSequence(drop) => {
                sequences::dropped(self.named(drop)?, drop, catalog)
            }
            SchemaChange::CreateView(create) => views::made(create, catalog),
            SchemaChange::DropView(drop) => Ok(views::dropped(self.named(drop)?, drop)),
            SchemaChange::CreateType(create) => types::made(create),
            SchemaChange::AlterType(alter) => types::altered(alter),
            SchemaChange::DropType(drop) => Ok(types::dropped(self.named(drop)?, drop)),
            SchemaChange::Rename(rename) => renames::made(rename, catalog),
            SchemaChange::Truncate(truncate) => emptying::made(truncate, catalog),
            SchemaChange::Comment(comment) => comments::made(comment, catalog),
            _ => Err(refused("this change of a table").into()),
        }
    }

    /// The name of what goes, of those that `drop` has.
    fn named(&self, drop: &Dropped) -> Result<Name, Unmade> {
        let named = drop.names().get(self.place);
        Ok(name(named.ok_or_else(|| refused("a DROP of nothing"))?)?)
    }
}

/// What `change`, one that `alter` makes, makes of its table, by the numbers of
/// `catalog`.
fn altered(
    (alter, change): (&AlterTable, &Altered),
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let of = name(alter.table())?;
    let held = catalog.rows_called(&of);
    let Some((rows, table)) = held.and_then(|rows| Some((rows, catalog.table(rows)?))) else {
        return Ok(TableChange::Astray(
            Undeclared::Missing(of),
            missing(alter.missing()),
        ));
    };
    match change {
        Altered::AddColumn(add) => {
            let column = column::declared(&of, add.column(), catalog)?;
            is_placed(rows, &column)?;
            column::are_of_kept(table.columns().iter().chain([&column]))?;
            let columns = std::slice::from_ref(&column);
            let keys = Keys::new(catalog, rows, (columns, table.keys())).all(add.constraints())?;
            let named = Referring::new(catalog, rows, (columns, &keys), Some(table));
            let references = named.all(add.constraints())?;
            let mut more = More {
                keys,
                references,
                conditions: Vec::new(),
            };
            let required = Requiring::new(catalog, rows, &more, Some(table));
            more.conditions = required.all(add.constraints())?;
            let otherwise = existing(add.existing());
            Ok(TableChange::Widen(rows, column, more, otherwise))
        }
        Altered::DropColumn(drop) => {
            let name = name(drop.column())?;
            let otherwise = missing(drop.missing());
            let property = catalog.property(&name);
            let column = property.and_then(|property| table.column(property));
            Ok(column.map_or_else(
                || TableChange::Astray(Undeclared::NoColumn(name), otherwise),
                |column| {
                    let dependents = dependents(drop.dependents());
                    TableChange::Narrow(rows, column.clone(), dependents, otherwise)
                },
            ))
        }
        Altered::AddConstraint(constraint) if matches!(constraint.rule(), Rule::References(_)) => {
            let named = Referring::new(catalog, rows, (table.columns(), &[]), Some(table));
            let mut references = named.all(std::slice::from_ref(constraint))?;
            let reference = references.pop();
            let reference = reference.ok_or_else(|| refused("this constraint"))?;
            Ok(TableChange::Refer(rows, reference))
        }
        Altered::AddConstraint(constraint) if matches!(constraint.rule(), Rule::Check(_)) => {
            let required = Requiring::new(catalog, rows, &More::default(), Some(table));
            let mut conditions = required.all(std::slice::from_ref(constraint))?;
            let condition = conditions.pop();
            let condition = condition.ok_or_else(|| refused("this constraint"))?;
            Ok(TableChange::Require(rows, condition))
        }
        Altered::AddConstraint(constraint) => {
            let keys = Keys::new(catalog, rows, (table.columns(), table.keys()));
            Ok(TableChange::Bind(rows, keys.key(constraint)?))
        }
        Altered::DropConstraint(drop) => {
            let otherwise = missing(drop.missing());
            let dependents = dependents(drop.dependents());
            let name = name(drop.name())?;
            Ok(TableChange::Unbind(rows, name, dependents, otherwise))
        }
        Altered::AlterColumn(change) => {
            let name = name(change.column())?;
            let property = catalog.property(&name);
            let Some(was) = property.and_then(|property| table.column(property)) else {
                return Ok(TableChange::Astray(
                    Undeclared::NoColumn(name),
                    Otherwise::Fails,
                ));
            };
            if let Some(restarted) = sequences::restarted((rows, was), change.said()) {
                return restarted;
            }
            let now = column::altered((rows, was), change.said(), catalog)?;
            let is_keyed = catalog.is_indexed(rows, now.property());
            if is_keyed && column::has_documents(now.kind()) {
                return Err(refused("an index of a column of this type").into());
            }
            let alteration = Alteration::new([was.clone(), now]);
            let alteration = conditions::retyped(alteration, (rows, table), catalog)?;
            Ok(TableChange::Alter(rows, Box::new(alteration)))
        }
        _ => Err(refused("this change of a table").into()),
    }
}

fn refused(what: &str) -> Refused {
    Refused::Unsupported(what.to_owned())
}

fn name(name: &str) -> Result<Name, Refused> {
    Name::new(name).map_err(|error| refused(&error.to_string()))
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
const fn dependents(dependents: Needing) -> Dependents {
    match dependents {
        Needing::Drop => Dependents::Go,
        _ => Dependents::Hold,
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
const fn missing(missing: OnMissing) -> Otherwise {
    match missing {
        OnMissing::Ignore => Otherwise::Holds,
        _ => Otherwise::Fails,
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
const fn existing(existing: OnExisting) -> Otherwise {
    match existing {
        OnExisting::Keep => Otherwise::Holds,
        _ => Otherwise::Fails,
    }
}

/// The table that `table` declares, and what its rows are.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
fn declared(table: &Declared, catalog: &Catalog) -> Result<(Rows, Table), Unmade> {
    let unnamed = || refused("a table whose name has no number");
    let label = name(table.name())?;
    let node = |text| catalog.node_label(&name(text)?).ok_or_else(unnamed);
    let columns = table.columns().iter();
    let columns = columns.map(|written| column::declared(&label, written, catalog));
    let columns = columns.collect::<Result<Vec<_>, _>>()?;
    column::are_of_kept(columns.iter())?;
    let having = |rows| -> Result<_, Unmade> {
        let keys = Keys::new(catalog, rows, (&columns, &[]));
        let keys = keys.all(table.constraints())?;
        let referring = Referring::new(catalog, rows, (&columns, &keys), None);
        let mut more = More {
            references: referring.all(table.constraints())?,
            keys,
            conditions: Vec::new(),
        };
        let required = Requiring::new(catalog, rows, &more, None);
        more.conditions = required.all(table.constraints())?;
        Ok(more)
    };
    let openness = match table.mode() {
        Mode::Strict => Openness::Strict,
        _ => Openness::Open,
    };
    let Shape::Edge(edge) = table.shape() else {
        let rows = Rows::Nodes(catalog.node_label(&label).ok_or_else(unnamed)?);
        for column in &columns {
            is_placed(rows, column)?;
        }
        let more = having(rows)?;
        let declared = Table::new(columns, more.keys).referring(more.references);
        let declared = declared.requiring(more.conditions);
        return Ok((rows, declared.opened(openness)));
    };
    let pairs = edge.connections().iter();
    let pairs = pairs.map(|pair| Ok((node(pair.from())?, node(pair.to())?)));
    let orphan = match edge.on_delete() {
        OnDelete::Cascade => Orphan::Goes,
        _ => Orphan::Holds,
    };
    let rows = catalog.edge_label(&label).map(Rows::Edges);
    let rows = rows.ok_or_else(unnamed)?;
    let more = having(rows)?;
    let declared = Table::new(columns, more.keys).opened(openness);
    let declared = declared.requiring(more.conditions);
    let _layout = declared.layout().map_err(|why| refused(&why.to_string()))?;
    let pairs = pairs.collect::<Result<_, Refused>>()?;
    Ok((rows, declared.between(pairs, orphan)))
}

/// Nothing, if rows such as `rows` can have the values of `column` where it is
/// to keep them.
fn is_placed(rows: Rows, column: &Column) -> Result<(), Refused> {
    let placed = match (column.storage(), rows) {
        (Storage::Record, _) => Ok(()),
        (Storage::Inline, Rows::Nodes(_)) => column.lies().map(|_| ()).ok_or(Unlaid::Loose),
        (Storage::Inline, Rows::Edges(_)) => Layout::of([column.lies()]).map(|_| ()),
    };
    placed.map_err(|why| refused(&why.to_string()))
}

/// The first of the names made of `parts` of which `is_taken` does not hold.
fn free(parts: &[&str], is_taken: impl Fn(&Name) -> bool) -> Result<Name, Refused> {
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
