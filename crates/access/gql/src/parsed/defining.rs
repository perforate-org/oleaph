//! The statements that declare tables, change them and drop them.

mod column;
mod comments;
mod conditions;
pub(crate) mod derived;
mod domains;
mod emptying;
pub(crate) mod falling;
mod keys;
mod references;
pub(crate) mod renames;
mod sequences;
pub(crate) mod types;
pub(crate) mod views;

pub use self::views::functions::untaught;

use std::collections::BTreeSet;

use leaph_sql::schema::{
    AlterTable, ColumnChange, Constraint, Dependents as Needing, Dropped, Mode, OnDelete,
    OnExisting, OnMissing, Part, Rule, SchemaChange, Shape, Table as Declared,
    TableChange as Altered,
};
use leaph_sql::{Lowered, SqlError, Verb};

use self::conditions::Requiring;
use self::derived::Derived;
use self::derived::likened::Likened;
use self::derived::refreshed::{self, Refill};
use self::falling::Fallout;
use self::keys::Keys;
use self::references::Referring;
use self::renames::Renaming;
use self::types::Relabelling;
use self::views::{functions, triggers};
use super::Unfit;
use super::indexing::{Dependents, IndexChange, Otherwise};
use super::tables::Named as Schema;
use super::text::Text;
use super::views::by;
use crate::catalog::layout::{Layout, Unlaid};
use crate::catalog::name::{Name, PUBLIC};
use crate::catalog::source::Callee;
use crate::catalog::table::alteration::Alteration;
use crate::catalog::table::alteration::recounting::Recounting;
use crate::catalog::table::alteration::renaming::unenumerated;
use crate::catalog::table::comment::Subject;
use crate::catalog::table::constraint::condition::Condition;
use crate::catalog::table::constraint::key::Key;
use crate::catalog::table::constraint::reference::Reference;
use crate::catalog::table::constraint::trigger::{Trigger, untriggered};
use crate::catalog::table::domain::Domain;
use crate::catalog::table::rows::Owner;
use crate::catalog::table::sequence::{Separate, Sequence};
use crate::catalog::table::undeclared::Caller;
use crate::catalog::table::view::routine::Function;
use crate::catalog::table::view::{Instead, Virtual};
use crate::catalog::table::{
    Column, More, Openness, Orphan, Rows, Sort, Storage, Table, Undeclared,
};
use crate::catalog::{Catalog, Named};
use crate::plan::lower::Refused;

/// A statement that parsed, which declares something.
#[derive(Debug)]
pub struct Defining {
    text: Text,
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

/// What the names in a statement are of.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Target {
    /// Things of this sort, which are to go.
    Gone(Sort),
    /// Parts of the table of this name.
    Part(Name),
    /// Anything.
    Other,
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
    /// All its rows are to keep to the reference or the condition of this name.
    Prove(Rows, Name),
    /// It is to have one more key, which the index of this name sees to.
    Adopt(Rows, Key, Name),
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
    /// A sequence is to count otherwise.
    Recount(Box<Recounting>),
    /// There is to be no sequence of this name any more.
    Uncount(Name, Dependents, Otherwise),
    /// There is to be a view of this name, and one that is there does that.
    Show(Name, Box<Virtual>, Instead),
    /// The query is what fills it from here on, and it takes what that says.
    Fill(Rows, Box<Virtual>, Openness),
    /// It is to have no rows before its query is asked again.
    Blank(Rows),
    /// There is to be no view of this name any more.
    Unshow(Name, Dependents, Otherwise),
    /// There is to be this function, and one that is there which takes the same does that.
    Teach(Callee, Box<Function>, Instead),
    /// There is to be no such function any more.
    Unteach(Callee, Dependents, Otherwise),
    /// It is to have this trigger, and one that is there of its name does that.
    Trigger(Rows, Box<Trigger>, Instead),
    /// It is to be without the trigger of this name.
    Untrigger(Rows, Name, Dependents, Otherwise),
    /// There is to be an enumerated type of this name, with these labels.
    Enumerate(Name, Vec<String>),
    /// There is to be a domain of this name.
    Confine(Name, Box<Domain>),
    /// An enumerated type is to have other labels, or another name, or a domain to be
    /// another.
    Relabel(Relabelling),
    /// There is to be no enumerated type and no domain of this name any more.
    Unenumerate(Name, Dependents, Otherwise),
    /// Something is to be called otherwise.
    Rename(Renaming),
    /// There is to be a schema of this name.
    House(Name, Otherwise),
    /// There is to be no schema of this name any more.
    Unhouse(Name, Dependents, Otherwise),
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
            (
                Self::Unshow(gone, ..),
                Undeclared::Viewed(name) | Undeclared::Calling(Caller::Query(name)),
            )
            | (
                Self::Unenumerate(gone, ..),
                Undeclared::Confined(name)
                | Undeclared::Calling(Caller::Domain(name) | Caller::Rules(name, _)),
            ) => gone.is_same(name),
            (Self::Unteach(gone, ..), Undeclared::Speaking(callee)) => gone == callee,
            (
                Self::Drop(gone, ..),
                Undeclared::Calling(
                    Caller::Rule(rows, _)
                    | Caller::Trigger(rows, _)
                    | Caller::Column((rows, _))
                    | Caller::Default((rows, _)),
                ),
            ) => gone == rows,
            (
                Self::Drop(gone, ..),
                Undeclared::Needed(name)
                | Undeclared::Viewed(name)
                | Undeclared::Calling(Caller::Query(name)),
            ) => catalog.rows_called(name) == Some(*gone),
            (Self::Drop(gone, ..), Undeclared::Numbering(name)) => catalog.is_counting(*gone, name),
            _ => false,
        }
    }

    /// Whether the statement says that it is fine to do nothing where `why` keeps this from
    /// being done: something is there already, or is not.
    #[must_use]
    pub const fn is_fine(&self, why: &Undeclared) -> bool {
        if let Self::Relabel(change) = self {
            return matches!(change.otherwise(), Otherwise::Holds)
                && matches!(why, Undeclared::LabelExists(_));
        }
        matches!(self.otherwise(), Otherwise::Holds)
            && matches!(
                why,
                Undeclared::Exists(_)
                    | Undeclared::Missing(_)
                    | Undeclared::ColumnExists(_)
                    | Undeclared::NoColumn(_)
                    | Undeclared::NoKey(_)
                    | Undeclared::IndexExists(_)
                    | Undeclared::NoIndex(_)
                    | Undeclared::SequenceExists(_)
                    | Undeclared::NoSequence(_)
                    | Undeclared::ViewExists(_)
                    | Undeclared::NoView(_)
                    | Undeclared::NoType(_)
                    | Undeclared::NoFunction(_)
                    | Undeclared::Uncallable(_)
                    | Undeclared::NoTrigger(..)
                    | Undeclared::SchemaExists(_)
                    | Undeclared::NoSchema(_)
            )
    }

    /// What to do where it is done already.
    const fn otherwise(&self) -> Otherwise {
        match self {
            Self::Make(_, _, otherwise)
            | Self::Widen(_, _, _, otherwise)
            | Self::Narrow(_, _, _, otherwise)
            | Self::Unbind(_, _, _, otherwise)
            | Self::Drop(_, _, otherwise)
            | Self::Index(
                IndexChange::Make { otherwise, .. } | IndexChange::Drop { otherwise, .. },
            )
            | Self::Count(_, _, otherwise)
            | Self::Uncount(_, _, otherwise)
            | Self::Unshow(_, _, otherwise)
            | Self::Unteach(_, _, otherwise)
            | Self::Untrigger(_, _, _, otherwise)
            | Self::Unenumerate(_, _, otherwise)
            | Self::House(_, otherwise)
            | Self::Unhouse(_, _, otherwise)
            | Self::Astray(_, otherwise) => *otherwise,
            Self::Relabel(change) => change.otherwise(),
            Self::Alter(..)
            | Self::Bind(..)
            | Self::Refer(..)
            | Self::Require(..)
            | Self::Prove(..)
            | Self::Adopt(..)
            | Self::Own(..)
            | Self::Restart(..)
            | Self::Recount(_)
            | Self::Show(..)
            | Self::Teach(..)
            | Self::Trigger(..)
            | Self::Fill(..)
            | Self::Blank(_)
            | Self::Enumerate(..)
            | Self::Confine(..)
            | Self::Rename(_)
            | Self::Empty(..)
            | Self::Remark(..) => Otherwise::Fails,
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
            | Self::Unteach(_, dependents, _)
            | Self::Untrigger(_, _, dependents, _)
            | Self::Unenumerate(_, dependents, _)
            | Self::Unhouse(_, dependents, _) => *dependents,
            Self::Make(..)
            | Self::Widen(..)
            | Self::Alter(..)
            | Self::Bind(..)
            | Self::Refer(..)
            | Self::Require(..)
            | Self::Prove(..)
            | Self::Adopt(..)
            | Self::Index(_)
            | Self::Count(..)
            | Self::Own(..)
            | Self::Restart(..)
            | Self::Recount(_)
            | Self::Show(..)
            | Self::Teach(..)
            | Self::Trigger(..)
            | Self::Fill(..)
            | Self::Blank(_)
            | Self::Enumerate(..)
            | Self::Confine(..)
            | Self::Relabel(_)
            | Self::Rename(_)
            | Self::House(..)
            | Self::Empty(..)
            | Self::Remark(..)
            | Self::Astray(..) => Dependents::Hold,
        }
    }

    /// `catalog` without what this takes away.
    fn taken(&self, catalog: &Catalog) -> Result<Catalog, Undeclared> {
        match self {
            Self::Drop(rows, ..) => {
                let leaving = catalog.leave(*rows)?;
                let since = leaving.table(*rows).map(Table::since);
                leaving.undeclare(*rows, since.unwrap_or_default())
            }
            Self::Narrow(rows, column, ..) => catalog.narrow(*rows, column.property()),
            Self::Unbind(rows, name, ..) => catalog.unbind(*rows, name),
            Self::Uncount(name, ..) => catalog.uncount(name),
            Self::Unshow(name, ..) => catalog.unshow(name),
            Self::Unteach(callee, ..) => untaught(catalog, callee),
            Self::Untrigger(rows, name, ..) => untriggered(catalog, *rows, name),
            Self::Unenumerate(name, ..) => unenumerated(catalog, name),
            Self::Unhouse(name, ..) => catalog.unhouse(name),
            Self::Index(IndexChange::Drop { name, finds, .. }) => {
                let there = catalog.index_called(name, *finds);
                let next = there.and_then(|id| catalog.unname(id).ok());
                next.ok_or_else(|| Undeclared::NoIndex(name.clone()))
            }
            Self::Astray(why, _) => Err(why.clone()),
            Self::Make(..)
            | Self::Widen(..)
            | Self::Alter(..)
            | Self::Bind(..)
            | Self::Refer(..)
            | Self::Require(..)
            | Self::Prove(..)
            | Self::Adopt(..)
            | Self::Index(IndexChange::Make { .. })
            | Self::Count(..)
            | Self::Own(..)
            | Self::Restart(..)
            | Self::Recount(_)
            | Self::Show(..)
            | Self::Teach(..)
            | Self::Trigger(..)
            | Self::Fill(..)
            | Self::Blank(_)
            | Self::Enumerate(..)
            | Self::Confine(..)
            | Self::Relabel(_)
            | Self::Rename(_)
            | Self::House(..)
            | Self::Empty(..)
            | Self::Remark(..) => Ok(catalog.clone()),
        }
    }

    /// Why it does nothing by what `catalog` has, where the statement says that this is
    /// fine.
    #[must_use]
    pub fn skipped(&self, catalog: &Catalog) -> Option<Undeclared> {
        let why = self.taken(catalog).err();
        why.filter(|why| self.is_fine(why))
    }

    /// What takes away, with all that needs that, what keeps this from being done as `why`
    /// says, by the numbers of `catalog`; `None` when that is nothing which could go.
    #[must_use]
    pub fn needing(&self, why: &Undeclared, catalog: &Catalog) -> Option<Self> {
        let (goes, holds) = (Dependents::Go, Otherwise::Holds);
        match (why, self) {
            (
                Undeclared::Viewed(name)
                | Undeclared::Needed(name)
                | Undeclared::Calling(Caller::Query(name)),
                _,
            ) => {
                let rows = catalog.rows_called(name);
                let table = rows.map(|rows| Self::Drop(rows, goes, holds));
                Some(table.unwrap_or_else(|| Self::Unshow(name.clone(), goes, holds)))
            }
            (Undeclared::Confined(name) | Undeclared::Calling(Caller::Domain(name)), _) => {
                Some(Self::Unenumerate(name.clone(), goes, holds))
            }
            (Undeclared::Calling(Caller::Rules(domain, rule)), _) => {
                domains::unruled(domain, rule, catalog).map(Self::Relabel)
            }
            (Undeclared::Typed(_, of, _) | Undeclared::Calling(Caller::Column(of)), _) => {
                Self::losing(*of, catalog)
            }
            (Undeclared::Speaking(callee), _) => Some(Self::Unteach(callee.clone(), goes, holds)),
            (Undeclared::Calling(Caller::Rule(rows, name)), _) => {
                Some(Self::Unbind(*rows, name.clone(), goes, holds))
            }
            (Undeclared::Calling(Caller::Trigger(rows, name)), _) => {
                Some(Self::Untrigger(*rows, name.clone(), goes, holds))
            }
            (Undeclared::Firing(name, table), _) => {
                let rows = catalog.rows_called(table)?;
                Some(Self::Untrigger(rows, name.clone(), goes, holds))
            }
            (Undeclared::Calling(Caller::Default((rows, property))), _) => {
                let column = catalog.table(*rows)?.column(*property)?;
                let to = [column.clone(), column.clone().preset_to(None)];
                Some(Self::Alter(*rows, Box::new(Alteration::new(to))))
            }
            (Undeclared::Calling(Caller::Index(name)), _) => Some(Self::Index(IndexChange::Drop {
                name: name.clone(),
                finds: None,
                otherwise: holds,
            })),
            (Undeclared::Computing(name), Self::Narrow(rows, ..)) => {
                Self::losing((*rows, catalog.property(name)?), catalog)
            }
            _ => None,
        }
    }

    /// What takes the column `of` away by the numbers of `catalog`, or the whole table
    /// where a query says what that has; `None` when there is no such column.
    fn losing(of: Owner, catalog: &Catalog) -> Option<Self> {
        let (rows, property) = of;
        let table = catalog.table(rows)?;
        let column = table.column(property)?.clone();
        let (goes, holds) = (Dependents::Go, Otherwise::Holds);
        Some(if table.openness().is_of_query() {
            Self::Drop(rows, goes, holds)
        } else {
            Self::Narrow(rows, column, goes, holds)
        })
    }
}

impl Defining {
    /// `text`, which [reads](super::views::read) as `parsed`, if that declares
    /// anything.
    pub(super) fn new(text: &Text, parsed: Box<leaph_sql::Parsed>) -> Self {
        let text = text.clone();
        Self { text, parsed }
    }

    /// What kind of statement it is.
    #[must_use]
    pub fn verb(&self) -> Verb {
        self.parsed.verb()
    }

    /// It as one that makes a table of the rows of a query, if it does.
    #[must_use]
    pub fn derived(&self) -> Option<Derived<'_>> {
        let table = self.parsed.fills()?;
        Some(Derived::new(&self.text, table))
    }

    /// It as one that makes a table like others, if it does.
    #[must_use]
    pub fn likened(&self) -> Option<Likened<'_>> {
        let table = self.parsed.likens()?;
        Some(Likened::new(&self.text, table))
    }

    /// The query of the view that it makes, if it makes one: what is wrong with it is found
    /// by the places in that.
    #[must_use]
    pub fn viewed(&self) -> Option<&str> {
        self.parsed
            .shows()
            .map(leaph_sql::schema::CreateView::query)
    }

    /// What it means by the names in `catalog`.
    fn meant(&self, catalog: &Catalog) -> Result<leaph_sql::Parsed, SqlError> {
        by(&self.text, catalog)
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
        let parsed = defining.meant(catalog)?;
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

    /// What falls with all that it takes away, by the numbers of `catalog`.
    #[must_use]
    pub fn fallout(&self, catalog: &Catalog) -> Fallout {
        let changes = self.pieces().filter_map(|piece| piece.change(catalog).ok());
        // The first is to be the first that is taken.
        let mut changes: Vec<_> = changes.collect();
        changes.reverse();
        Fallout::new(changes, catalog)
    }

    /// How it is carried out.
    #[must_use]
    pub fn pace(&self) -> Pace {
        let is_whole = |change: &Altered| {
            let column = match change {
                Altered::AlterColumn(column) => column,
                Altered::DropColumn(drop) => {
                    return dependents(drop.dependents()) == Dependents::Go;
                }
                _ => return false,
            };
            let said = column.said();
            matches!(
                said,
                ColumnChange::Type(_)
                    | ColumnChange::Work { .. }
                    | ColumnChange::Domain { .. }
                    | ColumnChange::Restart(_)
                    | ColumnChange::Count(_)
            )
        };
        // A table that goes with it may have to lose its rows first.
        let is_alone = |needing| dependents(needing) == Dependents::Hold;
        match &self.0 {
            SchemaChange::AlterTable(alter) => match alter.changes() {
                [change] if !is_whole(change) => Pace::Staged,
                _ => Pace::AtOnce,
            },
            // All of them go, or none.
            SchemaChange::DropTable(drop) | SchemaChange::DropIndex(drop)
                if drop.names().len() == 1 && is_alone(drop.dependents()) =>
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
            | SchemaChange::CreateFunction(_)
            | SchemaChange::DropFunction(_)
            | SchemaChange::CreateTrigger(_)
            | SchemaChange::DropTrigger(_)
            | SchemaChange::FillTable(_)
            | SchemaChange::RefreshView(_)
            | SchemaChange::DropMaterializedView(_)
            | SchemaChange::CreateType(_)
            | SchemaChange::AlterType(_)
            | SchemaChange::DropType(_)
            | SchemaChange::CreateDomain(_)
            | SchemaChange::AlterDomain(_)
            | SchemaChange::DropDomain(_)
            | SchemaChange::CreateSchema(_)
            | SchemaChange::DropSchema(_)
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
            SchemaChange::DropFunction(drop) => drop.functions().len(),
            SchemaChange::DropTable(drop)
            | SchemaChange::DropIndex(drop)
            | SchemaChange::DropSequence(drop)
            | SchemaChange::DropView(drop)
            | SchemaChange::DropMaterializedView(drop)
            | SchemaChange::DropType(drop)
            | SchemaChange::DropDomain(drop)
            | SchemaChange::DropSchema(drop) => drop.names().len(),
            _ => 1,
        };
        let whole = &self.0;
        (0..count).map(move |place| Piece { whole, place })
    }

    /// What its names are of.
    #[must_use]
    pub fn target(&self) -> Target {
        let sort = match &self.0 {
            SchemaChange::DropTable(_) => Sort::Table,
            SchemaChange::DropIndex(_) => Sort::Index,
            SchemaChange::DropSequence(_) => Sort::Sequence,
            SchemaChange::DropView(_) => Sort::View,
            SchemaChange::DropMaterializedView(_) => Sort::Materialized,
            SchemaChange::AlterTable(alter) => {
                return Name::new(alter.table()).map_or(Target::Other, Target::Part);
            }
            _ => return Target::Other,
        };
        Target::Gone(sort)
    }

    /// How it asks again what fills a table of `catalog`: `None` when it does not, or not
    /// a table that is there.
    #[must_use]
    pub fn refill(&self, catalog: &Catalog) -> Option<Refill> {
        if let SchemaChange::RefreshView(refresh) = &self.0 {
            Refill::of(refresh, catalog)
        } else {
            None
        }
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
        if let SchemaChange::DropSchema(drop) = &self.0 {
            if dependents(drop.dependents()) == Dependents::Go {
                together = emptied(drop.names(), catalog)?;
            }
        } else if matches!(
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
                TableChange::Unteach(callee, dependents, _)
                    if catalog.functions().any(|(other, _)| *other == callee) =>
                {
                    TableChange::Unteach(callee, dependents, Otherwise::Holds)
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
    /// What falls with what it takes away, by the numbers of `catalog`.
    #[must_use]
    pub fn fallout(&self, catalog: &Catalog) -> Fallout {
        if let SchemaChange::Truncate(truncate) = self.whole {
            return Fallout::of_rows(emptying::needs(truncate, catalog));
        }
        Fallout::new(self.change(catalog).into_iter().collect(), catalog)
    }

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
        if let Some(astray) = self.homeless(catalog)? {
            return Ok(astray);
        }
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
                let table = self.found(drop, Sort::Table, catalog)?;
                let otherwise = missing(drop.missing());
                let Some(rows) = catalog.rows_called(&table) else {
                    return Ok(TableChange::Astray(Undeclared::Missing(table), otherwise));
                };
                is_changed_by_hand(rows, catalog)?;
                Ok(TableChange::Drop(
                    rows,
                    dependents(drop.dependents()),
                    otherwise,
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
                name: self.found(drop, Sort::Index, catalog)?,
                finds: None,
                otherwise: missing(drop.missing()),
            })),
            SchemaChange::CreateSequence(create) => sequences::made(create, catalog),
            SchemaChange::AlterSequence(alter) => sequences::altered(alter, self.place, catalog),
            SchemaChange::DropSequence(drop) => {
                sequences::dropped(self.found(drop, Sort::Sequence, catalog)?, drop, catalog)
            }
            SchemaChange::CreateView(create) => views::made(create, catalog),
            SchemaChange::DropView(drop) => {
                Ok(views::dropped(self.found(drop, Sort::View, catalog)?, drop))
            }
            SchemaChange::CreateFunction(create) => functions::made(create, catalog),
            SchemaChange::DropFunction(drop) => functions::dropped(drop, self.place, catalog),
            SchemaChange::CreateTrigger(create) => triggers::made(create, catalog),
            SchemaChange::DropTrigger(drop) => triggers::dropped(drop, catalog),
            SchemaChange::FillTable(fill) if let Some(view) = fill.view() => {
                refreshed::made((fill, view), catalog)
            }
            SchemaChange::RefreshView(refresh) => refreshed::blank(refresh, catalog),
            SchemaChange::DropMaterializedView(drop) => refreshed::dropped(
                &self.found(drop, Sort::Materialized, catalog)?,
                drop,
                catalog,
            ),
            SchemaChange::CreateType(create) => types::made(create),
            SchemaChange::AlterType(alter) => types::altered(alter, catalog),
            SchemaChange::DropType(drop) => Ok(types::dropped(self.named(drop)?, drop)),
            SchemaChange::CreateDomain(create) => domains::made(create, catalog),
            SchemaChange::AlterDomain(alter) => domains::altered(alter, catalog),
            SchemaChange::DropDomain(drop) => domains::dropped(self.named(drop)?, drop, catalog),
            SchemaChange::CreateSchema(create) => {
                let otherwise = existing(create.existing());
                Ok(match house(create.name()) {
                    Err(Unmade::Astray(why)) => TableChange::Astray(why, otherwise),
                    name => TableChange::House(name?, otherwise),
                })
            }
            SchemaChange::DropSchema(drop) => self.unhoused(drop),
            SchemaChange::Rename(rename) => {
                if let Some(rule) = domains::renames(rename) {
                    return domains::recalled(rename, rule, catalog);
                }
                renames::made(rename, catalog)
            }
            SchemaChange::Truncate(truncate) => emptying::made(truncate, catalog),
            SchemaChange::Comment(comment) => comments::made(comment, catalog),
            // They are of several statements.
            SchemaChange::FillTable(_) | SchemaChange::LikeTable(_) => {
                Err(refused("a table like something else at once").into())
            }
            _ => Err(refused("this change of a table").into()),
        }
    }

    /// What `drop` takes away, which is of schemas.
    fn unhoused(&self, drop: &Dropped) -> Result<TableChange, Unmade> {
        let name = self.named(drop)?;
        if name.as_str() == PUBLIC {
            return Err(refused("a graph without the schema public").into());
        }
        let (dependents, otherwise) = (dependents(drop.dependents()), missing(drop.missing()));
        Ok(TableChange::Unhouse(name, dependents, otherwise))
    }

    /// That there is no such schema in `catalog` as what goes is said to be in, if there is
    /// none.
    fn homeless(&self, catalog: &Catalog) -> Result<Option<TableChange>, Unmade> {
        let (named, otherwise) = if let SchemaChange::DropTable(drop)
        | SchemaChange::DropIndex(drop)
        | SchemaChange::DropSequence(drop)
        | SchemaChange::DropView(drop)
        | SchemaChange::DropMaterializedView(drop)
        | SchemaChange::DropType(drop)
        | SchemaChange::DropDomain(drop) = self.whole
        {
            (self.named(drop)?, drop.missing())
        } else if let SchemaChange::DropFunction(drop) = self.whole
            && let Some(signature) = drop.functions().get(self.place)
        {
            (name(signature.name())?, drop.missing())
        } else {
            return Ok(None);
        };
        let schema = named.halves().0.map(Name::new).transpose();
        let schema = schema.ok().flatten();
        let schema = schema.filter(|schema| catalog.schema(schema).is_none());
        Ok(schema
            .map(|schema| TableChange::Astray(Undeclared::NoSchema(schema), missing(otherwise))))
    }

    /// As [`Self::named`], where what `catalog` has of that name is of this `sort`, if there
    /// is anything.
    fn found(&self, drop: &Dropped, sort: Sort, catalog: &Catalog) -> Result<Name, Unmade> {
        let name = self.named(drop)?;
        match falling::sort_called(&name, catalog) {
            Some(other) if other != sort => Err(Undeclared::Unlike(name, sort, other).into()),
            _ => Ok(name),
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
            absent(of, catalog)?,
            missing(alter.missing()),
        ));
    };
    is_changed_by_hand(rows, catalog)?;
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
        Altered::AddConstraint(constraint) => constrained(constraint, (rows, table), catalog),
        Altered::ValidateConstraint(named) => {
            let name = ruling((rows, table), named, catalog)?;
            if table.key(&name).is_some() {
                return Err(
                    refused("VALIDATE CONSTRAINT of a key, which an index sees to,").into(),
                );
            }
            Ok(TableChange::Prove(rows, name))
        }
        Altered::AdoptIndex(adopt) => {
            let keys = Keys::new(catalog, rows, (table.columns(), table.keys()));
            let (key, index) = keys.adopted(adopt)?;
            Ok(TableChange::Adopt(rows, key, index))
        }
        Altered::DropConstraint(drop) => {
            let otherwise = missing(drop.missing());
            let dependents = dependents(drop.dependents());
            let name = ruling((rows, table), drop.name(), catalog)?;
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
            if let Some(restarted) = sequences::restarted((rows, was), change.said(), catalog) {
                return restarted;
            }
            let now = column::altered((rows, was), change.said(), catalog)?;
            let is_keyed = catalog.is_indexed(rows, now.property());
            if is_keyed && column::has_documents(now.kind()) {
                return Err(refused("an index of a column of this type").into());
            }
            let mut alteration = Alteration::new([was.clone(), now]);
            if let ColumnChange::Work { by, .. } = change.said() {
                if was.computed().is_some() {
                    return Err(refused("USING for a column that is computed").into());
                }
                alteration = alteration.worked(conditions::clause(by, catalog)?);
            }
            let alteration = conditions::retyped(alteration, (rows, table), catalog)?;
            Ok(TableChange::Alter(rows, Box::new(alteration)))
        }
        _ => Err(refused("this change of a table").into()),
    }
}

/// That there is no table called `name` in `catalog`, or that this is something else.
fn absent(name: Name, catalog: &Catalog) -> Result<Undeclared, Undeclared> {
    match falling::sort_called(&name, catalog) {
        Some(other) => Err(Undeclared::Unlike(name, Sort::Table, other)),
        None => Ok(Undeclared::Missing(name)),
    }
}

/// What `constraint` makes of `table`, that of `rows`, by the numbers of `catalog`.
fn constrained(
    constraint: &Constraint,
    (rows, table): (Rows, &Table),
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let one = std::slice::from_ref(constraint);
    let unread = || refused("this constraint");
    match constraint.rule() {
        Rule::References(_) => {
            let named = Referring::new(catalog, rows, (table.columns(), &[]), Some(table));
            let reference = named.all(one)?.pop();
            Ok(TableChange::Refer(rows, reference.ok_or_else(unread)?))
        }
        Rule::Check(_) => {
            let required = Requiring::new(catalog, rows, &More::default(), Some(table));
            let condition = required.all(one)?.pop();
            Ok(TableChange::Require(rows, condition.ok_or_else(unread)?))
        }
        Rule::Primary(_) | Rule::Unique(..) | _ => {
            let keys = Keys::new(catalog, rows, (table.columns(), table.keys()));
            let key = keys.key(constraint)?;
            // What is no key does not say its schema.
            let own = plain(key.name(), catalog);
            if own != *key.name() && table.keeps(&own) {
                return Err(Undeclared::KeyExists(own).into());
            }
            Ok(TableChange::Bind(rows, key))
        }
    }
}

/// Nothing, unless a query alone says what the table of `rows` is.
fn is_changed_by_hand(rows: Rows, catalog: &Catalog) -> Result<(), Undeclared> {
    let table = catalog.table(rows);
    if table.is_some_and(|table| table.openness().is_of_query()) {
        return Err(Undeclared::Queried(catalog.called(rows)));
    }
    Ok(())
}

fn refused(what: &str) -> Refused {
    Refused::Unsupported(what.to_owned())
}

fn name(name: &str) -> Result<Name, Refused> {
    Name::new(name).map_err(|error| refused(&error.to_string()))
}

/// What takes away all that `catalog` has in the schemas called `schemas`.
fn emptied(schemas: &[String], catalog: &Catalog) -> Result<Vec<TableChange>, Refused> {
    let (dependents, otherwise) = (Dependents::Go, Otherwise::Holds);
    let schemas = schemas.iter().map(|schema| name(schema));
    let schemas = schemas.collect::<Result<Vec<_>, _>>()?;
    let inner = schemas.iter().flat_map(|schema| catalog.within(schema));
    let gone = inner.filter_map(|(subject, called)| match subject {
        Subject::Table(rows) => Some(TableChange::Drop(rows, dependents, otherwise)),
        Subject::View(_) => Some(TableChange::Unshow(called, dependents, otherwise)),
        Subject::Sequence(_) => Some(TableChange::Uncount(called, dependents, otherwise)),
        Subject::Type(_) => Some(TableChange::Unenumerate(called, dependents, otherwise)),
        Subject::Function(callee) => Some(TableChange::Unteach(callee, dependents, otherwise)),
        // It goes with its table.
        Subject::Index(_) | Subject::Column(..) | Subject::Rule(..) | Subject::Schema(_) => None,
    });
    Ok(gone.collect())
}

/// `name` for a schema.
fn house(name: &str) -> Result<Name, Unmade> {
    let name = self::name(name)?;
    if name.as_str() == PUBLIC {
        return Err(Undeclared::SchemaExists(name).into());
    }
    let is_reserved = name.as_str().starts_with("pg_") || name.as_str() == "information_schema";
    if is_reserved || !name.is_of_one() {
        return Err(refused("a schema of this name").into());
    }
    Ok(name)
}

/// `own`, as the name of something in the schema of `catalog` that `other` is in.
fn beside(other: &Name, own: &str, catalog: &Catalog) -> Result<Name, Refused> {
    let beside = catalog.beside(other, own);
    beside.map_err(|error| refused(&error.to_string()))
}

/// What is called `name` in its schema of `catalog`.
fn plain(name: &Name, catalog: &Catalog) -> Name {
    let (_, own) = catalog.parts(name);
    own
}

/// What the constraint of the table of `rows` that a statement calls `name` is called
/// in `catalog`: a key has the name of its index, which is in a schema.
fn ruling((rows, table): (Rows, &Table), name: &str, catalog: &Catalog) -> Result<Name, Refused> {
    let whole = beside(&catalog.called(rows), name, catalog)?;
    if table.key(&whole).is_some() {
        Ok(whole)
    } else {
        self::name(name)
    }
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
    let node = |text| -> Result<_, Unmade> {
        let end = catalog.node_label(&name(text)?).ok_or_else(unnamed)?;
        is_changed_by_hand(Rows::Nodes(end), catalog)?;
        Ok(end)
    };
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
    let pairs = pairs.collect::<Result<_, Unmade>>()?;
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
