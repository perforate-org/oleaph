//! The columns of tables as statements declare them and change them.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType};
use leaph_gql::value::uuid::Uuid;
use leaph_gql_eval::store::{is_storable, store};
use leaph_sql::schema::{
    Column as Written, ColumnChange, ColumnDefault, Generated, Giving as Given, Nullability,
    OnMissing, Storage as Kept,
};
use oleaph_data::PropertyId;

use super::conditions::{clause, under};
use super::{Unmade, name, refused};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::source::Source;
use crate::catalog::table::column::Under;
use crate::catalog::table::column::preset::{Filling, Giving, Preset, Uuids};
use crate::catalog::table::kind::{self, Kind};
use crate::catalog::table::{Column, Need, Rows, Storage, Undeclared};
use crate::plan::given::{NOW, USER};
use crate::plan::lower::{self, Refused};
use crate::run::eval::constant;

/// What a column is told that is to be changed as one that numbers rows, and is
/// none.
pub(super) const NO_IDENTITY: &str = "this change of a column that is no identity";

/// The column that `written` declares of the table called `table`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
pub(super) fn declared(
    table: &Name,
    written: &Written,
    catalog: &Catalog,
) -> Result<Column, Unmade> {
    let called = name(written.name())?;
    let property = catalog.property(&called);
    let names = [table.clone(), called];
    let kind = stored(written.value_type())?;
    let preset = written.default();
    let preset = preset.map_or(Ok(None), |value| {
        let own = || own_name(&names, written.sequence(), catalog);
        default(value, written.value_type(), own, catalog)
    })?;
    let need = match written.nullability() {
        Nullability::NotNull => Need::Required,
        _ => Need::Optional,
    };
    let property = property.ok_or_else(|| refused("a column whose name has no number"))?;
    let storage = match written.storage() {
        Kept::Inline => Storage::Inline,
        _ => Storage::Record,
    };
    let domain = written.domain().map(|of| confined(of, property, catalog));
    let column = Column::new(property, kind).needed(need);
    let column = column.stored_in(storage).confined(domain.transpose()?);
    Ok(column.preset_to(preset))
}

/// How the column for `property` goes by the domain called `of`.
fn confined(of: &str, property: PropertyId, catalog: &Catalog) -> Result<Under, Unmade> {
    let of = name(of)?;
    let there = catalog.domains().get(&of).map(|(called, _)| called);
    let called = there.ok_or(Undeclared::NoType(of))?;
    Ok(under(catalog, called, property)?)
}

/// Nothing, unless one of the columns is computed of another that is, or of itself.
pub(super) fn are_of_kept<'c>(
    columns: impl Iterator<Item = &'c Column> + Clone,
) -> Result<(), Refused> {
    let computed = columns.clone().filter(|column| column.computed().is_some());
    let computed: BTreeSet<_> = computed.map(Column::property).collect();
    let mut clauses = columns.filter_map(Column::computed);
    if clauses.any(|clause| clause.properties().any(|read| computed.contains(&read))) {
        return Err(refused("a column that is computed of one that is computed"));
    }
    Ok(())
}

/// The default `value` of a column that keeps values of `kind`; `None` when
/// that is to have none, where a sequence of its own is to be called what `own`
/// says.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "leaph may come to say more than this knows"
)]
pub(super) fn default(
    value: &ColumnDefault,
    kind: &ValueType,
    own: impl FnOnce() -> Result<Name, Unmade>,
    catalog: &Catalog,
) -> Result<Option<Preset>, Unmade> {
    let number = |giving, steps: &_| Ok(Preset::number(giving, *steps, own()?));
    let preset = match value {
        ColumnDefault::Value(stated) if is_null(stated.value()) => return Ok(None),
        ColumnDefault::Value(stated) => {
            Ok(preset(stated.value(), stated.written(), kind, catalog)?)
        }
        ColumnDefault::Next(name) => next(name, kind, catalog),
        ColumnDefault::Computed(formula) => Ok(Preset::Computed(clause(formula, catalog)?)),
        ColumnDefault::Generated(Generated::Serial(steps)) => number(Giving::Free, steps),
        ColumnDefault::Generated(Generated::Identity(steps)) => number(Giving::Identity, steps),
        ColumnDefault::Generated(Generated::Always(steps)) => number(Giving::Refused, steps),
        ColumnDefault::Generated(Generated::RandomUuid) => Ok(uuids(Uuids::Random, kind)?),
        ColumnDefault::Generated(Generated::TimelyUuid) => Ok(uuids(Uuids::Timely, kind)?),
        _ => Err(refused("a default that is made for each row").into()),
    };
    preset.map(Some)
}

/// How many bytes of the name of a table, and of that of a column, a name after both
/// has at most.
const LONGEST: usize = 120;

/// What the sequence is to be called with which the column numbers its rows that
/// `of` names with its table: what is `said`, or else by both names, with a number
/// where something is called so.
fn own_name(of: &[Name; 2], said: Option<&str>, catalog: &Catalog) -> Result<Name, Unmade> {
    if let Some(said) = said {
        return Ok(name(said)?);
    }
    let [table, column] = of;
    let there = catalog.column_called(table, column);
    let there = there.and_then(|(rows, property)| catalog.table(rows)?.column(property));
    if let Some(there) = there.and_then(Column::sequence_name) {
        return Ok(there.clone());
    }
    let [first, second] = of.each_ref().map(|name| name.begin(LONGEST));
    let plain = format!("{first}_{second}_seq");
    let numbered = (1_u32..).map(|number| format!("{plain}{number}"));
    for called in std::iter::once(plain.clone()).chain(numbered) {
        let called = name(&called)?;
        if catalog.taken(&called, &[]).is_none() {
            return Ok(called);
        }
    }
    Err(refused("a sequence that no name is left for").into())
}

/// Whether `value` is no value, whatever it is cast to.
fn is_null(value: &Expr) -> bool {
    if let ExprKind::Paren(inner) | ExprKind::Cast { expr: inner, .. } = &value.kind {
        return is_null(inner);
    }
    matches!(value.kind, ExprKind::Literal(Value::Null))
}

/// The next number of the sequence called `text` as the default of a column
/// that keeps values of `kind`.
fn next(text: &str, kind: &ValueType, catalog: &Catalog) -> Result<Preset, Unmade> {
    let sequence = catalog.sequence(text);
    let sequence = sequence.ok_or(Undeclared::NoSequence(name(text)?))?;
    is_numbered(kind)?;
    Ok(Preset::Next(sequence))
}

/// Nothing, if a column that keeps values of `kind` can have numbers.
fn is_numbered(kind: &ValueType) -> Result<(), Refused> {
    let kept = store(Value::Int64(1), kind);
    kept.map(|_| ())
        .map_err(|error| refused(&format!("a default that is {error}")))
}

/// Whether rows have a number in `column` that it is an identity by.
pub(super) fn is_identity(column: &Column) -> bool {
    matches!(
        column.filling(),
        Some(Filling::Number(Giving::Identity | Giving::Refused))
    )
}

/// `column` of the table of `rows` once what `change` says is declared of it.
pub(super) fn altered(
    (rows, column): (Rows, &Column),
    change: &ColumnChange,
    catalog: &Catalog,
) -> Result<Column, Unmade> {
    let same = column.clone();
    match change {
        ColumnChange::Type(kind)
        | ColumnChange::Work {
            value_type: kind,
            domain: None,
            ..
        } => Ok(retyped(column, kind, catalog)?.confined(None)),
        ColumnChange::Domain { name, value_type }
        | ColumnChange::Work {
            value_type,
            domain: Some(name),
            ..
        } => {
            let under = confined(name, column.property(), catalog)?;
            Ok(retyped(column, value_type, catalog)?.confined(Some(under)))
        }
        ColumnChange::Nullability(Nullability::NotNull) => Ok(same.needed(Need::Required)),
        ColumnChange::Nullability(_) => Ok(same.needed(Need::Optional)),
        ColumnChange::Default(_) if column.computed().is_some() => {
            Err(refused("another default of a column that is computed").into())
        }
        ColumnChange::Default(_) if is_identity(column) => {
            Err(refused("another default of a column that numbers the rows").into())
        }
        ColumnChange::Default(Some(ColumnDefault::Generated(
            Generated::Serial(_) | Generated::Identity(_) | Generated::Always(_),
        ))) => Err(refused("to number the rows of a table that is there").into()),
        ColumnChange::Default(Some(ColumnDefault::Next(name)))
            if catalog.sequence(name) == column.sequence(rows)
                && column.sequence(rows).is_some() =>
        {
            Ok(same)
        }
        ColumnChange::Default(preset) => {
            let none = || Err(refused("to number the rows of a table that is there").into());
            let preset = preset.as_ref();
            let preset = preset.map_or(Ok(None), |value| {
                default(value, column.kind(), none, catalog)
            })?;
            Ok(same.preset_to(preset))
        }
        ColumnChange::Identity(given, steps, called) => {
            if column.own_filling().is_some() {
                return Err(refused("an identity that has a default already").into());
            }
            if column.need() == Need::Optional {
                return Err(refused("an identity that is not NOT NULL").into());
            }
            if !is_whole(column.kind()) {
                return Err(refused("numbers of rows that are of this type").into());
            }
            let names = [
                catalog.called(rows),
                catalog.property_called(column.property()),
            ];
            let own = own_name(&names, called.as_deref(), catalog)?;
            Ok(same.preset_to(Some(Preset::number(giving(*given), *steps, own))))
        }
        ColumnChange::NoIdentity(_) if is_identity(column) => Ok(same.preset_to(None)),
        ColumnChange::NoIdentity(OnMissing::Ignore) => Ok(same),
        ColumnChange::Giving(given) if is_identity(column) => {
            Ok(same.represet(|preset| Ok::<_, Unmade>(preset.giving(giving(*given))))?)
        }
        ColumnChange::NoIdentity(_) | ColumnChange::Giving(_) => Err(refused(NO_IDENTITY).into()),
        ColumnChange::Restart(_) | _ => Err(refused("this change of a column").into()),
    }
}

/// `column`, whose values are to be of `kind`.
fn retyped(column: &Column, kind: &ValueType, catalog: &Catalog) -> Result<Column, Refused> {
    let retyped = column.clone().of_kind(stored(kind)?);
    match column.own_filling() {
        // What is computed is computed again.
        None | Some(Filling::Computed(_)) => Ok(retyped),
        Some(Filling::Written(value, written)) => {
            let as_it_is = preset(value, written, kind, catalog);
            let preset = as_it_is.or_else(|_| preset(&cast(value, kind), written, kind, catalog));
            Ok(retyped.preset_to(Some(preset?)))
        }
        Some(Filling::Uuid(made)) => Ok(retyped.preset_to(Some(uuids(made, kind)?))),
        Some(Filling::Next(_)) => is_numbered(kind).map(|()| retyped),
        Some(Filling::Number(_)) if is_whole(kind) => {
            let fitting = retyped.represet(|preset| preset.retyped([column.kind(), kind]));
            fitting.map_err(|why| refused(&why.to_string()))
        }
        Some(Filling::Number(_)) => Err(refused("numbers of rows that are of this type")),
    }
}

/// Whether a row may say another number than the one it is `given`.
const fn giving(given: Given) -> Giving {
    match given {
        Given::ByDefault => Giving::Identity,
        Given::Always => Giving::Refused,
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
pub(super) fn stored(kind: &ValueType) -> Result<Kind, Refused> {
    let kept = is_storable(kind).then(|| Kind::new(kind)).flatten();
    kept.ok_or_else(|| refused("a column of this type"))
}

/// Whether values of `kind` are JSON documents, vectors or lists of them, which no index
/// has a place for among others.
pub(super) fn has_documents(kind: &ValueType) -> bool {
    if let ValueType::NotNull(inner)
    | ValueType::List {
        element_type: inner,
        ..
    } = kind
    {
        return has_documents(inner);
    }
    matches!(kind, ValueType::Json | ValueType::Vector { .. })
}

/// Whether something is in values of `kind` that an index can tell of: they are documents,
/// texts that are searched, or arrays of what is none.
pub(super) fn has_contents(kind: &ValueType) -> bool {
    if let ValueType::NotNull(inner) = kind {
        return has_contents(inner);
    }
    if let ValueType::List { element_type, .. } = kind {
        return !has_documents(element_type);
    }
    matches!(kind, ValueType::Json | ValueType::TsVector)
}

/// How many numbers the vectors of `kind` have, for an index of them.
///
/// # Errors
///
/// What such an index would be of, where it does not say or its values are no vectors.
pub(super) fn dimensions(kind: &ValueType) -> Result<u64, &'static str> {
    if let ValueType::NotNull(inner) = kind {
        return dimensions(inner);
    }
    let ValueType::Vector { dimensions } = kind else {
        return Err("an index of how near what are no vectors is");
    };
    dimensions.ok_or("an index of vectors whose type does not say how many numbers they have")
}

/// Whether values of `kind` are texts, which have words.
pub(super) fn is_text(kind: &ValueType) -> bool {
    if let ValueType::NotNull(inner) = kind {
        return is_text(inner);
    }
    matches!(
        kind,
        ValueType::String { .. } | ValueType::Char { .. } | ValueType::Varchar { .. }
    )
}

/// New `uuids` as the default of a column that keeps values of `kind`: UUIDs,
/// or texts that are long enough.
fn uuids(uuids: Uuids, kind: &ValueType) -> Result<Preset, Refused> {
    let some = Value::Uuid(Uuid::from_bytes([0; 16]));
    store(some, kind)
        .map(|_| Preset::Uuid(uuids))
        .map_err(|error| refused(&format!("a default that is {error}")))
}

/// The default `value`, `written` so in SQL, of a column that keeps values of
/// `kind`.
fn preset(
    value: &Expr,
    written: &str,
    kind: &ValueType,
    catalog: &Catalog,
) -> Result<Preset, Refused> {
    let refuse = |why: &dyn std::fmt::Display| refused(&format!("a default that is {why}"));
    let some = BTreeMap::from([
        (NOW.to_owned(), Value::ZonedDateTime(0, 0, 0)),
        (USER.to_owned(), Value::Text("anyone".to_owned())),
    ]);
    let made = |expression: &Expr| {
        let made = constant(&lower::preset(expression, catalog, &some)?);
        made.map_err(|fault| refuse(&fault))
    };
    let given = made(value)?;
    let (value, kept) = match store(given, kind) {
        // A date is what is left of a moment.
        Err(_) if is_of_time(kind) => {
            let left = cast(value, kind);
            let kept = store(made(&left)?, kind);
            (Cow::Owned(left), kept)
        }
        kept => (Cow::Borrowed(value), kept),
    };
    let kept = kept.map_err(|error| refuse(&error))?;
    let is_labels = Kind::new(kind).is_some_and(|kind| kind.enumerated().is_some());
    let preset = if is_labels {
        // Those of its type may be others some day.
        Source::new(&literal(kept))
    } else {
        Source::new(&*value)
    };
    let preset = preset.ok_or_else(|| refused("a default of this form"))?;
    Ok(Preset::Source(preset, written.to_owned()))
}

/// Whether values of `kind` say when something is.
const fn is_of_time(kind: &ValueType) -> bool {
    matches!(
        kind,
        ValueType::Date
            | ValueType::Time
            | ValueType::LocalTime { .. }
            | ValueType::ZonedTime { .. }
            | ValueType::DateTime
            | ValueType::LocalDateTime { .. }
            | ValueType::ZonedDateTime { .. }
            | ValueType::Timestamp
    )
}

/// What says `value`, a label or a list of such.
fn literal(value: Value) -> Expr {
    Expr::new(if let Value::List(each) = value {
        ExprKind::ListLiteral(each.into_iter().map(literal).collect())
    } else {
        ExprKind::Literal(value)
    })
}

/// `column`, whose values are labels, where the second of `labels` is in place of
/// the first.
pub(super) fn reworded(column: &Column, labels: &[String; 2]) -> Column {
    let preset = column.own_filling().and_then(|own| match own {
        Filling::Written(value, _) => Source::new(&other(value, labels)),
        Filling::Number(_) | Filling::Next(_) | Filling::Uuid(_) | Filling::Computed(_) => None,
    });
    // It is told by the label that it is.
    let after = column.clone().reworded(labels.clone());
    after.preset_to(preset.map(|preset| Preset::Source(preset, String::new())))
}

/// `expr`, a [literal], with the second of `labels` for the first.
#[expect(clippy::wildcard_enum_match_arm, reason = "no literal is another")]
fn other(expr: &Expr, labels: &[String; 2]) -> Expr {
    Expr::new(match &expr.kind {
        ExprKind::Literal(value) => ExprKind::Literal(kind::reworded(value.clone(), labels)),
        ExprKind::ListLiteral(each) => {
            ExprKind::ListLiteral(each.iter().map(|one| other(one, labels)).collect())
        }
        same => same.clone(),
    })
}

#[cfg(test)]
mod tests {
    use leaph_sql::schema::{ColumnChange, ColumnDefault, Generated, Steps};

    use super::altered;
    use crate::catalog::Catalog;
    use crate::catalog::table::alteration::tests::{PERSON, done};

    #[test]
    fn a_column_that_is_there_does_not_come_to_number_the_rows() {
        let (catalog, rows) = done(&Catalog::default(), PERSON);
        let [id, ..] = catalog.table(rows).unwrap().columns() else {
            panic!("it has columns");
        };
        let steps = Steps::of(id.kind());
        for made in [
            Generated::Serial(steps),
            Generated::Identity(steps),
            Generated::Always(steps),
        ] {
            let change = ColumnChange::Default(Some(ColumnDefault::Generated(made)));
            assert!(altered((rows, id), &change, &catalog).is_err(), "{made:?}");
        }
    }
}
