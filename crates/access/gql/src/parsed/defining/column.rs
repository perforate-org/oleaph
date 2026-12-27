//! The columns of tables as statements declare them and change them.

use std::collections::BTreeMap;

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType};
use leaph_gql::value::uuid::Uuid;
use leaph_gql_eval::store::{is_storable, store};
use leaph_sql::schema::{
    Column as Written, ColumnChange, ColumnDefault, Generated, Nullability, Storage as Kept,
};

use super::{name, refused};
use crate::catalog::Catalog;
use crate::catalog::table::preset::{Filling, Giving, Preset, Uuids};
use crate::catalog::table::source::Source;
use crate::catalog::table::{Column, Need, Storage};
use crate::plan::given::NOW;
use crate::plan::lower::{self, Refused};
use crate::run::eval::constant;

/// The column that `written` declares.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
pub(super) fn declared(written: &Written, catalog: &Catalog) -> Result<Column, Refused> {
    let property = catalog.property(&name(written.name())?);
    let kind = stored(written.value_type())?;
    let preset = written.default();
    let preset = preset.map(|value| default(value, written.value_type(), catalog));
    let preset = preset.transpose()?;
    let need = match written.nullability() {
        Nullability::NotNull => Need::Required,
        _ => Need::Optional,
    };
    let property = property.ok_or_else(|| refused("a column whose name has no number"))?;
    let storage = match written.storage() {
        Kept::Inline => Storage::Inline,
        _ => Storage::Record,
    };
    let column = Column::new(property, kind).needed(need);
    let column = column.stored_in(storage);
    Ok(column.preset_to(preset))
}

/// The default `value` of a column that keeps values of `kind`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
fn default(value: &ColumnDefault, kind: &ValueType, catalog: &Catalog) -> Result<Preset, Refused> {
    match value {
        ColumnDefault::Value(value) => preset(value, kind, catalog),
        ColumnDefault::Generated(Generated::Serial) => Ok(Preset::number(Giving::Free)),
        ColumnDefault::Generated(Generated::Identity) => Ok(Preset::number(Giving::Identity)),
        ColumnDefault::Generated(Generated::Always) => Ok(Preset::number(Giving::Refused)),
        ColumnDefault::Generated(Generated::RandomUuid) => uuids(Uuids::Random, kind),
        ColumnDefault::Generated(Generated::TimelyUuid) => uuids(Uuids::Timely, kind),
        _ => Err(refused("a default that is made for each row")),
    }
}

/// `column` once what `change` says is declared of it.
pub(super) fn altered(
    column: &Column,
    change: &ColumnChange,
    catalog: &Catalog,
) -> Result<Column, Refused> {
    let same = column.clone();
    match change {
        ColumnChange::Type(kind) => {
            let retyped = same.of_kind(stored(kind)?);
            match column.filling() {
                None => Ok(retyped),
                Some(Filling::Written(value)) => {
                    let as_it_is = preset(value, kind, catalog);
                    let preset = as_it_is.or_else(|_| preset(&cast(value, kind), kind, catalog));
                    Ok(retyped.preset_to(Some(preset?)))
                }
                Some(Filling::Uuid(made)) => Ok(retyped.preset_to(Some(uuids(made, kind)?))),
                Some(Filling::Number(_)) if is_whole(kind) => Ok(retyped),
                Some(Filling::Number(_)) => Err(refused("numbers of rows that are of this type")),
            }
        }
        ColumnChange::Nullability(Nullability::NotNull) => Ok(same.needed(Need::Required)),
        ColumnChange::Nullability(_) => Ok(same.needed(Need::Optional)),
        ColumnChange::Default(_)
            if matches!(
                column.filling(),
                Some(Filling::Number(Giving::Identity | Giving::Refused))
            ) =>
        {
            Err(refused("another default of a column that numbers the rows"))
        }
        ColumnChange::Default(Some(ColumnDefault::Generated(
            Generated::Serial | Generated::Identity | Generated::Always,
        ))) => Err(refused("to number the rows of a table that is there")),
        ColumnChange::Default(preset) => {
            let preset = preset.as_ref();
            let preset = preset.map(|value| default(value, column.kind(), catalog));
            Ok(same.preset_to(preset.transpose()?))
        }
        _ => Err(refused("this change of a column")),
    }
}

/// Whether the numbers of rows may be of `kind`.
const fn is_whole(kind: &ValueType) -> bool {
    matches!(
        kind,
        ValueType::Int16 { .. } | ValueType::Int32 { .. } | ValueType::Int64 { .. }
    )
}

/// `value` brought to `kind`.
fn cast(value: &Expr, kind: &ValueType) -> Expr {
    Expr::new(ExprKind::Cast {
        expr: Box::new(value.clone()),
        target: kind.clone(),
    })
}

/// `kind` as the type of a column.
fn stored(kind: &ValueType) -> Result<Source<ValueType>, Refused> {
    let source = is_storable(kind).then(|| Source::new(kind)).flatten();
    source.ok_or_else(|| refused("a column of this type"))
}

/// Whether values of `kind` are JSON documents or lists of them, which no index
/// has a place for.
pub(super) fn has_documents(kind: &ValueType) -> bool {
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

#[cfg(test)]
mod tests {
    use leaph_sql::schema::{ColumnChange, ColumnDefault, Generated};

    use super::altered;
    use crate::catalog::Catalog;
    use crate::catalog::table::tests::{PERSON, done};

    #[test]
    fn a_column_that_is_there_does_not_come_to_number_the_rows() {
        let (catalog, rows) = done(&Catalog::default(), PERSON);
        let [id, ..] = catalog.table(rows).unwrap().columns() else {
            panic!("it has columns");
        };
        for made in [Generated::Serial, Generated::Identity, Generated::Always] {
            let change = ColumnChange::Default(Some(ColumnDefault::Generated(made)));
            assert!(altered(id, &change, &catalog).is_err(), "{made:?}");
        }
    }
}
