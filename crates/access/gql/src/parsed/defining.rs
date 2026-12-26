//! The statements that declare tables, change them and drop them.

use std::collections::BTreeMap;

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ValueType};
use leaph_gql::value::uuid::Uuid;
use leaph_gql_eval::store::{is_storable, store};
use leaph_sql::schema::{
    Column as Written, ColumnDefault, Generated, Mode, Nullability, OnDelete, OnExisting,
    OnMissing, SchemaChange, Shape, Storage as Kept, Table as Declared, Uniqueness,
};
use leaph_sql::{Lowered, SqlError, Verb};

use super::indexing::Otherwise;
use super::tables::Named as Schema;
use crate::catalog::index::Sharing;
use crate::catalog::layout::Layout;
use crate::catalog::name::Name;
use crate::catalog::table::preset::{Giving, Preset, Uuids};
use crate::catalog::table::source::Source;
use crate::catalog::table::{Column, Need, Openness, Orphan, Rows, Storage, Table};
use crate::catalog::{Catalog, Named};
use crate::plan::given::NOW;
use crate::plan::lower::{self, Refused};
use crate::run::eval::constant;

/// A statement that parsed, which declares something.
#[derive(Debug)]
pub struct Defining(Box<leaph_sql::Parsed>);

/// What a statement declares, by names: what it means is for a catalog to
/// say that has all of [`Self::names`].
#[derive(Debug, Clone, PartialEq)]
pub struct Definition(SchemaChange);

/// What is to become of a table, by the numbers of a catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a table comes, changes or goes")]
pub enum TableChange {
    /// There is to be one.
    Make(Rows, Table, Otherwise),
    /// It is to have one more column.
    Widen(Rows, Column),
    /// It is to have a column less.
    Narrow {
        /// The table.
        rows: Rows,
        /// The column, by its property; `None` when there is none.
        column: Option<Column>,
        /// What the statement calls it.
        name: Name,
        /// What if there is none.
        otherwise: Otherwise,
    },
    /// There is to be none any more.
    Drop(Rows, Otherwise),
    /// It is of a table that is not there.
    Missing(Name, Otherwise),
}

impl Defining {
    /// `sql`, if it declares anything.
    pub(super) const fn new(sql: Box<leaph_sql::Parsed>) -> Self {
        Self(sql)
    }

    /// What kind of statement it is.
    #[must_use]
    pub fn verb(&self) -> Verb {
        self.0.verb()
    }

    /// What it declares, where the names there are be those in `catalog`.
    ///
    /// # Errors
    ///
    /// [`SqlError`].
    pub fn definition(&self, catalog: &Catalog) -> Result<Definition, SqlError> {
        if let Lowered::Schema(change) = self.0.lower(&Schema::new(catalog))? {
            Ok(Definition(change))
        } else {
            Err(SqlError::SchemaStatement)
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
impl Definition {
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
            SchemaChange::AddColumn(add) => {
                names.push(Named::Property(name(add.column().name())?));
            }
            _ => {}
        }
        Ok(names)
    }

    /// The change, by the numbers of `catalog`, which has all names.
    ///
    /// # Errors
    ///
    /// [`Refused`].
    pub fn change(&self, catalog: &Catalog) -> Result<TableChange, Refused> {
        match &self.0 {
            SchemaChange::CreateTable(table) => {
                let otherwise = match table.existing() {
                    OnExisting::Keep => Otherwise::Holds,
                    _ => Otherwise::Fails,
                };
                let (rows, declared) = declared(table, catalog)?;
                Ok(TableChange::Make(rows, declared, otherwise))
            }
            SchemaChange::AddColumn(add) => {
                let table = name(add.table())?;
                let column = column(add.column(), catalog)?;
                // The rows that there are would each get their own.
                let is_timeless = |preset| lower::preset(preset, catalog, &BTreeMap::new()).is_ok();
                if !column.preset().is_none_or(is_timeless) {
                    return Err(refused("a new column whose default is the time"));
                }
                let Some(rows) = rows(catalog, &table) else {
                    return Ok(TableChange::Missing(table, Otherwise::Fails));
                };
                is_placed(rows, &column)?;
                Ok(TableChange::Widen(rows, column))
            }
            SchemaChange::DropColumn(drop) => {
                let (of, name) = (name(drop.table())?, name(drop.column())?);
                let Some(rows) = rows(catalog, &of) else {
                    return Ok(TableChange::Missing(of, Otherwise::Fails));
                };
                let property = catalog.property(&name);
                let table = catalog.table(rows);
                let column = property.and_then(|property| table?.column(property).cloned());
                Ok(TableChange::Narrow {
                    rows,
                    column,
                    name,
                    otherwise: missing(drop.missing()),
                })
            }
            SchemaChange::DropTable(drop) => {
                let table = name(drop.table())?;
                let otherwise = missing(drop.missing());
                let rows = rows(catalog, &table);
                Ok(rows.map_or(TableChange::Missing(table, otherwise), |rows| {
                    TableChange::Drop(rows, otherwise)
                }))
            }
            _ => Err(refused("this change of a table")),
        }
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
const fn missing(missing: OnMissing) -> Otherwise {
    match missing {
        OnMissing::Ignore => Otherwise::Holds,
        _ => Otherwise::Fails,
    }
}

/// The rows of the declared table that `catalog` calls `name`.
fn rows(catalog: &Catalog, name: &Name) -> Option<Rows> {
    let nodes = catalog.node_label(name).map(Rows::Nodes);
    let edges = catalog.edge_label(name).map(Rows::Edges);
    let mut declared = nodes.into_iter().chain(edges);
    declared.find(|rows| catalog.table(*rows).is_some())
}

/// The table that `table` declares, and what its rows are.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
fn declared(table: &Declared, catalog: &Catalog) -> Result<(Rows, Table), Refused> {
    let unnamed = || refused("a table whose name has no number");
    let label = name(table.name())?;
    let node = |text| catalog.node_label(&name(text)?).ok_or_else(unnamed);
    let is_key = |column: &&Written| table.primary_key() == Some(column.name());
    if table
        .columns()
        .iter()
        .find(is_key)
        .is_some_and(|key| has_documents(key.value_type()))
    {
        return Err(refused("a key of this type"));
    }
    let columns = table
        .columns()
        .iter()
        .map(|written| column(written, catalog));
    let key = table.primary_key().map(name).transpose()?;
    let key = key.and_then(|key| catalog.property(&key));
    let openness = match table.mode() {
        Mode::Strict => Openness::Strict,
        _ => Openness::Open,
    };
    let declared = Table::new(columns.collect::<Result<_, _>>()?, key).opened(openness);
    let Shape::Edge(edge) = table.shape() else {
        let rows = Rows::Nodes(catalog.node_label(&label).ok_or_else(unnamed)?);
        for column in declared.columns() {
            is_placed(rows, column)?;
        }
        return Ok((rows, declared));
    };
    let pairs = edge.connections().iter();
    let pairs = pairs.map(|pair| Ok((node(pair.from())?, node(pair.to())?)));
    let orphan = match edge.on_delete() {
        OnDelete::Cascade => Orphan::Goes,
        _ => Orphan::Holds,
    };
    let _layout = declared.layout().map_err(|why| refused(&why.to_string()))?;
    let rows = catalog.edge_label(&label).map(Rows::Edges);
    let declared = declared.between(pairs.collect::<Result<_, Refused>>()?, orphan);
    Ok((rows.ok_or_else(unnamed)?, declared))
}

/// Nothing, if rows such as `rows` can have the values of `column` where it is
/// to keep them.
fn is_placed(rows: Rows, column: &Column) -> Result<(), Refused> {
    match (column.storage(), rows) {
        (Storage::Record, _) => Ok(()),
        (Storage::Inline, Rows::Nodes(_)) => {
            Err(refused("a column of nodes that is stored inline"))
        }
        (Storage::Inline, Rows::Edges(_)) => Layout::of([column.lies()])
            .map(|_| ())
            .map_err(|why| refused(&why.to_string())),
    }
}

/// The column that `written` declares.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
fn column(written: &Written, catalog: &Catalog) -> Result<Column, Refused> {
    let property = catalog.property(&name(written.name())?);
    let kind = written.value_type();
    if !is_storable(kind) {
        return Err(refused("a column of this type"));
    }
    let kind = Source::new(kind).ok_or_else(|| refused("a column of this type"))?;
    let preset = match written.default() {
        None => None,
        Some(ColumnDefault::Value(value)) => Some(preset(value, written.value_type(), catalog)?),
        Some(ColumnDefault::Generated(Generated::Serial)) => Some(Preset::number(Giving::Free)),
        Some(ColumnDefault::Generated(Generated::Identity)) => {
            Some(Preset::number(Giving::Identity))
        }
        Some(ColumnDefault::Generated(Generated::Always)) => Some(Preset::number(Giving::Refused)),
        Some(ColumnDefault::Generated(Generated::RandomUuid)) => {
            Some(uuids(Uuids::Random, written.value_type())?)
        }
        Some(ColumnDefault::Generated(Generated::TimelyUuid)) => {
            Some(uuids(Uuids::Timely, written.value_type())?)
        }
        Some(_) => return Err(refused("a default that is made for each row")),
    };
    let need = match written.nullability() {
        Nullability::NotNull => Need::Required,
        _ => Need::Optional,
    };
    let sharing = match written.uniqueness() {
        Uniqueness::Unique if has_documents(written.value_type()) => {
            return Err(refused("a unique column of this type"));
        }
        Uniqueness::Unique => Sharing::One,
        _ => Sharing::Many,
    };
    let property = property.ok_or_else(|| refused("a column whose name has no number"))?;
    let storage = match written.storage() {
        Kept::Inline => Storage::Inline,
        _ => Storage::Record,
    };
    let column = Column::new(property, kind).needed(need).shared(sharing);
    let column = column.stored_in(storage);
    Ok(column.preset_to(preset))
}

/// Whether values of `kind` are JSON documents or lists of them, which no index
/// has a place for.
fn has_documents(kind: &ValueType) -> bool {
    if let ValueType::NotNull(inner)
    | ValueType::List {
        element_type: inner,
        ..
    } = kind
    {
        return has_documents(inner);
    }
    *kind == ValueType::Json
}

/// New `uuids` as the default of a column that keeps values of `kind`: UUIDs,
/// or texts that are long enough.
fn uuids(uuids: Uuids, kind: &ValueType) -> Result<Preset, Refused> {
    let some = Value::Uuid(Uuid::from_bytes([0; 16]));
    store(some, kind)
        .map(|_| Preset::Uuid(uuids))
        .map_err(|error| refused(&format!("a default that is {error}")))
}

/// The default `value` of a column that keeps values of `kind`.
fn preset(value: &Expr, kind: &ValueType, catalog: &Catalog) -> Result<Preset, Refused> {
    let refuse = |why: &dyn std::fmt::Display| refused(&format!("a default that is {why}"));
    let preset = Source::new(value).ok_or_else(|| refused("a default of this form"))?;
    let some_time = BTreeMap::from([(NOW.to_owned(), Value::ZonedDateTime(0, 0, 0))]);
    let made = constant(&lower::preset(value, catalog, &some_time)?);
    let made = made.map_err(|fault| refuse(&fault))?;
    let kept = store(made, kind);
    kept.map(|_| Preset::Source(preset))
        .map_err(|error| refuse(&error))
}
