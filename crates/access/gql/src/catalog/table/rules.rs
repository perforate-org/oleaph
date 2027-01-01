//! Whether what is written keeps to the tables it is in, and what it does not go
//! with by the names of a catalog.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql_eval::store::NotStored;
use oleaph_data::{PropertyId, Record};

use super::constraint::condition::Binds;
use super::constraint::reference::Reference;
use super::preset::Giving;
use super::{Column, Need, Rows, Stage, Table, Tables};
use crate::catalog::Catalog;
use crate::catalog::index::entry::{Doubled, Seen};
use crate::catalog::index::part::{Part, Reckons};
use crate::catalog::name::{Name, PUBLIC};
use crate::catalog::source::Clause;

/// What may be written to a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "it says all that there is")]
pub enum Openness {
    /// Anything, also under a property that it has no column for.
    Open,
    /// What it has columns for, or another table of the row has.
    Strict,
    /// Nothing: its rows are what a query said, until that is asked again.
    Kept,
    /// Nothing, as its query is still to be asked: it has no rows, and may not be read.
    Blank,
}

/// What of a table something would break. Nothing is changed then.
///
/// It knows numbers alone: [`Self::told`] says it by names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Breach {
    /// The table.
    rows: Rows,
    why: Why,
    /// What the row keeps that it is about, or what of that is known. `None` when
    /// it is any row of the table that was there before this was asked of it.
    held: Option<Box<Record>>,
}

/// Why something does not keep to a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Why {
    /// It has nothing in a column that has to have something.
    Null(PropertyId),
    /// It has what the column cannot keep.
    Value(PropertyId, NotStored),
    /// It has what is none of the labels of a column's type.
    Unlabelled(PropertyId),
    /// It has a property that there is no column for.
    Undeclared(PropertyId),
    /// It is an edge between vertices that it may not go between.
    Ends,
    /// It has another value than before in a column that numbers rows for
    /// good, or one that is not computed in a column that is.
    Fixed(PropertyId),
    /// It names a row by the reference of this place among those of the table,
    /// and there is none.
    Unmatched(usize),
    /// It is a row that rows of the table still name by the reference of this
    /// place, and is to be another or none.
    Named(usize),
    /// It does not meet the condition of this place among those of the table.
    Unmet(usize),
    /// The table is on its way out.
    Leaving,
    /// Its rows are what a query said.
    Kept,
}

impl Openness {
    /// Each, in the place of its tag.
    pub(super) const ALL: [Self; 4] = [Self::Open, Self::Strict, Self::Kept, Self::Blank];

    /// What it is written as.
    pub(super) const fn tag(self) -> u8 {
        match self {
            Self::Open => 0,
            Self::Strict => 1,
            Self::Kept => 2,
            Self::Blank => 3,
        }
    }

    /// Whether a query alone says what is in the table.
    #[must_use]
    pub const fn is_of_query(self) -> bool {
        matches!(self, Self::Kept | Self::Blank)
    }
}

impl Breach {
    /// That `why` something does not keep to the table of `rows`.
    pub(crate) const fn new(rows: Rows, why: Why) -> Self {
        Self {
            rows,
            why,
            held: None,
        }
    }

    /// It, of a row that keeps `held`.
    pub(crate) fn of(self, held: Record) -> Self {
        let held = Some(Box::new(held));
        Self { held, ..self }
    }

    /// It, whatever the row keeps.
    pub(crate) fn unheld(self) -> Self {
        Self { held: None, ..self }
    }

    /// The table that something does not keep to.
    pub(crate) const fn rows(&self) -> Rows {
        self.rows
    }

    /// The table of the row that it is about, by `catalog`: one that rows of the
    /// other name is of the table that they refer to.
    pub(crate) fn holder(&self, catalog: &Catalog) -> Rows {
        let Why::Named(place) = self.why else {
            return self.rows;
        };
        let reference = self.referred(catalog, place);
        reference.map_or(self.rows, |reference| Rows::Nodes(reference.to()))
    }

    /// Why it is one.
    #[must_use]
    pub const fn why(&self) -> Why {
        self.why
    }

    /// It in words, by the names in `catalog`.
    #[must_use]
    pub fn told(&self, catalog: &Catalog) -> String {
        let table = match self.rows {
            Rows::Nodes(label) => catalog.node_label_name(label),
            Rows::Edges(label) => catalog.edge_label_name(label),
        };
        let table = table.map_or_else(|| self.rows.number().to_string(), ToString::to_string);
        let column = |property: PropertyId| {
            let name = catalog.property_name(property);
            name.map_or_else(|| property.get().to_string(), ToString::to_string)
        };
        match self.why {
            Why::Null(property) => {
                format!("{} of the table {table} may not be null", column(property))
            }
            Why::Value(property, why) => {
                format!(
                    "a value for {} of the table {table} is {why}",
                    column(property)
                )
            }
            Why::Unlabelled(property) => {
                format!(
                    "a value for {} of the table {table} is none of the labels of its type",
                    column(property)
                )
            }
            Why::Undeclared(property) => {
                format!("the table {table} has no column {}", column(property))
            }
            Why::Fixed(property) => {
                format!(
                    "{} of the table {table} is the number of a row for good",
                    column(property)
                )
            }
            Why::Ends => format!("an edge of the table {table} may not go between these nodes"),
            Why::Unmatched(place) => {
                let reference = self.reference(catalog, place);
                format!("a row of the table {table} names one by {reference} that is not there")
            }
            Why::Named(place) => {
                let reference = self.reference(catalog, place);
                format!("rows of the table {table} name this one by {reference}")
            }
            Why::Unmet(place) => {
                let of = catalog.table(self.rows);
                let condition = of.and_then(|of| of.conditions().get(place));
                let condition = condition.map(|condition| condition.name().to_string());
                let condition = condition.unwrap_or_else(|| place.to_string());
                format!("a row of the table {table} does not meet {condition}")
            }
            Why::Leaving => format!("the table {table} is being dropped"),
            Why::Kept => format!("cannot change materialized view \"{table}\""),
        }
    }

    /// What of the table it is about, by the names in `catalog`.
    #[must_use]
    pub fn about(&self, catalog: &Catalog) -> About {
        let table = catalog.table(self.rows);
        let holder = catalog.table(self.holder(catalog));
        let part = match self.why {
            Why::Null(property)
            | Why::Value(property, _)
            | Why::Unlabelled(property)
            | Why::Undeclared(property)
            | Why::Fixed(property) => catalog.property_name(property).cloned().map(Blamed::Column),
            Why::Unmatched(place) | Why::Named(place) => {
                self.referred(catalog, place).map(|reference| {
                    let to = catalog.called(Rows::Nodes(reference.to()));
                    let (_, to) = catalog.parts(&to);
                    Blamed::Reference(reference.name().clone(), to)
                })
            }
            Why::Unmet(place) => {
                let condition = table.and_then(|table| table.conditions().get(place));
                condition.map(|condition| Blamed::Constraint(condition.name().clone()))
            }
            Why::Ends | Why::Leaving | Why::Kept => None,
        };
        let about = About::new(self.rows, part, catalog);
        let Some((holder, held)) = holder.zip(self.held.as_deref()) else {
            return about;
        };
        let by = match self.why {
            Why::Unmatched(place) => self.referred(catalog, place).map(Reference::by),
            Why::Named(place) => self.referred(catalog, place).map(Reference::key),
            Why::Null(_)
            | Why::Value(..)
            | Why::Unlabelled(_)
            | Why::Undeclared(_)
            | Why::Fixed(_)
            | Why::Unmet(_)
            | Why::Ends
            | Why::Leaving
            | Why::Kept => None,
        };
        let columns: Vec<_> = by.map_or_else(
            || holder.columns().iter().collect(),
            |by| {
                let columns = by.properties().map(|property| holder.column(property));
                columns.flatten().collect()
            },
        );
        let values = columns.into_iter().map(|column| {
            let value = held.get(column.property());
            let value = value.map(Value::from_binary_bytes).transpose().ok()?;
            Some(Shown {
                name: catalog.property_name(column.property())?.to_string(),
                column: Some(column.clone()),
                value: value.unwrap_or(Value::Null),
            })
        });
        about.of(values.collect::<Option<_>>().unwrap_or_default())
    }

    /// The reference in `place` among those of the table, as `catalog` has it.
    fn referred<'c>(&self, catalog: &'c Catalog, place: usize) -> Option<&'c Reference> {
        catalog.table(self.rows)?.references().get(place)
    }

    /// What the reference in `place` among those of the table is called.
    fn reference(&self, catalog: &Catalog, place: usize) -> String {
        self.referred(catalog, place).map_or_else(
            || place.to_string(),
            |reference| reference.name().to_string(),
        )
    }
}

impl fmt::Display for Breach {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.told(&Catalog::default()))
    }
}

impl std::error::Error for Breach {}

/// The part of `seen` that carries the label of `rows`: what it keeps.
pub(crate) fn row(rows: Rows, seen: Option<Seen<'_>>) -> Option<&Record> {
    match (rows, seen?) {
        (Rows::Nodes(label), Seen::Node(labels, record)) => {
            labels.contains(&label).then_some(record)
        }
        (Rows::Edges(label), Seen::Edge(carried, record)) => (label == carried).then_some(record),
        (Rows::Nodes(_), Seen::Edge(..)) | (Rows::Edges(_), Seen::Node(..)) => None,
    }
}

/// The tables that `after` is a row of, each with what it kept as a row of
/// that `before` and what it keeps now.
fn rows_of<'s>(
    tables: &'s Tables,
    before: Option<Seen<'s>>,
    after: Seen<'s>,
) -> impl Iterator<Item = (Rows, &'s Table, Option<&'s Record>, &'s Record)> {
    tables.iter().filter_map(move |(rows, table)| {
        let now = row(rows, Some(after))?;
        Some((rows, table, row(rows, before), now))
    })
}

/// What `after`, which was `before`, keeps once its values are of the types
/// of their columns in `tables`; `None` when they are.
pub(crate) fn typed(
    tables: &Tables,
    before: Option<Seen<'_>>,
    after: Seen<'_>,
) -> Result<Option<Record>, Breach> {
    let (Seen::Node(_, record) | Seen::Edge(_, record)) = after;
    let all: Vec<_> = rows_of(tables, before, after).collect();
    let mut typed = BTreeMap::new();
    for (property, kept) in record.iter() {
        let columns = all.iter().filter_map(|(rows, table, was, _)| {
            let is_new = was.and_then(|was| was.get(property)) != Some(kept);
            Some((*rows, table.column(property).filter(|_| is_new)?))
        });
        let bytes = agreed(&columns.collect::<Vec<_>>(), kept)?;
        if bytes != kept {
            let _none = typed.insert(property, bytes);
        }
    }
    let first = all.first().zip(typed.keys().next().copied());
    let Some(((rows, ..), property)) = first else {
        return Ok(None);
    };
    let others = record.iter();
    let others = others.filter(|(other, _)| !typed.contains_key(other));
    let mut whole: BTreeMap<_, _> = others
        .map(|(other, value)| (other, value.to_vec()))
        .collect();
    whole.append(&mut typed);
    let is_large = |_| Breach::new(*rows, Why::Value(property, NotStored::TooLong));
    Record::of(whole).map(Some).map_err(is_large)
}

/// What all of `columns`, each of the table of the rows beside it, keep where
/// `value` is written.
fn agreed(columns: &[(Rows, &Column)], value: &[u8]) -> Result<Vec<u8>, Breach> {
    let mut agreed = value.to_vec();
    for (rows, column) in columns {
        agreed = keep(column, *rows, &agreed)?;
    }
    // What one table makes of a value another may not keep.
    let several = if let [_, _, ..] = columns {
        columns
    } else {
        &[]
    };
    several.iter().try_for_each(|(rows, column)| {
        let is_so = keep(column, *rows, &agreed)? == agreed;
        let why = Why::Value(column.property(), NotStored::Mistyped);
        is_so.then_some(()).ok_or_else(|| Breach::new(*rows, why))
    })?;
    Ok(agreed)
}

/// What `column`, one of the table of `rows`, keeps where `value` is written,
/// both as bytes.
fn keep(column: &Column, rows: Rows, value: &[u8]) -> Result<Vec<u8>, Breach> {
    kept_by(column, rows, value, Column::stored)
}

/// What `column`, one of the table of `rows`, has `value` be by `how`, both as
/// bytes.
fn kept_by(
    column: &Column,
    rows: Rows,
    value: &[u8],
    how: impl Fn(&Column, Value) -> Result<Value, NotStored>,
) -> Result<Vec<u8>, Breach> {
    let refuse = |why| {
        let why = if column.enumerated().is_some() {
            Why::Unlabelled(column.property())
        } else {
            Why::Value(column.property(), why)
        };
        Breach::new(rows, why)
    };
    let given = Value::from_binary_bytes(value);
    let given = given.map_err(|_| refuse(NotStored::Mistyped))?;
    let stored = how(column, given).map_err(refuse)?;
    let stored = stored.to_binary_bytes();
    stored.map_err(|_| refuse(NotStored::Mistyped))
}

/// Nothing, unless something that was `before` and is `after` does not keep
/// to one of `tables` that it is in: whatever it did not have before.
pub(crate) fn check(
    tables: &Tables,
    before: Option<Seen<'_>>,
    after: Seen<'_>,
) -> Result<(), Breach> {
    let mut declared = None;
    for (rows, table, was, now) in rows_of(tables, before, after) {
        let refuse = |why| Err(Breach::new(rows, why));
        if table.stage == Stage::Leaving && was.is_none() {
            return refuse(Why::Leaving);
        }
        if table.openness.is_of_query() && was != Some(now) {
            return refuse(Why::Kept);
        }
        let is_new = |property| was.is_none_or(|was| was.get(property) != now.get(property));
        if let Some(property) = missing(table, now).find(|property| is_new(*property)) {
            return Err(Breach::new(rows, Why::Null(property)).of(now.clone()));
        }
        if let Some(property) = was.and_then(|was| renumbered(table, was, now)) {
            return refuse(Why::Fixed(property));
        }
        if table.openness == Openness::Open {
            continue;
        }
        let known = declared.get_or_insert_with(|| self::declared(tables, after));
        let mut others = now.iter().map(|(property, _)| property);
        let other = others.find(|other| !known.contains(other) && is_new(*other));
        if let Some(property) = other {
            return refuse(Why::Undeclared(property));
        }
    }
    Ok(())
}

/// What says something of a row.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Rule {
    /// The condition of the table of these rows that is in this place.
    Condition(Rows, usize),
    /// The domain of a column, which fails by itself.
    Domain,
}

/// What something says, which is what the first is, and what the row of a table keeps
/// that it says that of.
pub(crate) type Doubt<'s> = (Rule, &'s Clause, &'s Record);

/// Each rule that `after`, which was `before`, may not meet any more as it says something
/// of what is another now: those of the types of columns first.
pub(crate) fn doubted<'s>(
    tables: &'s Tables,
    before: Option<Seen<'s>>,
    after: Seen<'s>,
) -> impl Iterator<Item = Doubt<'s>> {
    rows_of(tables, before, after).flat_map(|(rows, table, was, now)| {
        let is_new = move |property| was.is_none_or(|was| was.get(property) != now.get(property));
        let conditions = table.conditions().iter().enumerate();
        let conditions = conditions.filter(move |(_, condition)| {
            // What a row was may not meet one that nobody held it against.
            was.is_none()
                || condition.binds() == Binds::Written
                || condition.says().properties().any(is_new)
        });
        let conditions = conditions
            .map(move |(place, condition)| (Rule::Condition(rows, place), condition.says(), now));
        let columns = table.columns().iter();
        let changed = columns.filter(move |column| was.is_none() || is_new(column.property()));
        let domains = changed.filter_map(Column::rules);
        let domains = domains.map(move |rules| (Rule::Domain, rules, now));
        domains.chain(conditions)
    })
}

/// Nothing, unless `after` is a row of the table of `rows` that does not keep
/// to it, whatever it had before. What it has beside the columns is asked of
/// a table that is new alone: a column that was dropped leaves some.
fn holds(tables: &Tables, rows: Rows, after: Seen<'_>) -> Result<(), Breach> {
    let is_of = |(of, ..): &(Rows, _, _, _)| *of == rows;
    let Some((_, table, _, now)) = rows_of(tables, None, after).find(is_of) else {
        return Ok(());
    };
    if let Some(property) = missing(table, now).next() {
        return Err(Breach::new(rows, Why::Null(property)));
    }
    if table.openness != Openness::Open && table.stage == Stage::Declared {
        let known = declared(tables, after);
        let mut others = now.iter().map(|(property, _)| property);
        if let Some(property) = others.find(|other| !known.contains(other)) {
            return Err(Breach::new(rows, Why::Undeclared(property)));
        }
    }
    Ok(())
}

/// Nothing, unless what carries `labels` goes with its tables, all of which are on
/// their way out.
pub(crate) fn stays(tables: &Tables, labels: &[NodeLabel]) -> Result<(), Breach> {
    let mut leaving = None;
    for label in labels {
        let rows = Rows::Nodes(*label);
        if tables.get(rows).is_none_or(|table| !table.is_leaving()) {
            return Ok(());
        }
        leaving = Some(rows);
    }
    leaving.map_or(Ok(()), |rows| Err(Breach::new(rows, Why::Leaving)))
}

/// Nothing, unless an edge of `label` may not go between vertices that carry
/// `from` and `to`.
pub(crate) fn joins(
    tables: &Tables,
    label: EdgeLabel,
    (from, to): (&[NodeLabel], &[NodeLabel]),
) -> Result<(), Breach> {
    let rows = Rows::Edges(label);
    let table = tables.get(rows);
    let is_so = table.is_none_or(|table| table.joins(from, to));
    is_so
        .then_some(())
        .ok_or_else(|| Breach::new(rows, Why::Ends))
}

/// What `after` keeps once it has all that its `tables` have computed of the rest,
/// by what `reckons`; `None` when they have nothing.
pub(crate) fn computed<R: Reckons + ?Sized>(
    tables: &Tables,
    after: Seen<'_>,
    reckons: &R,
) -> Result<Option<Record>, R::Error>
where
    R::Error: From<Breach>,
{
    let mut computed: BTreeMap<PropertyId, Option<Vec<u8>>> = BTreeMap::new();
    let (Seen::Node(_, record) | Seen::Edge(_, record)) = after;
    let mut last = None;
    for (rows, table, _, now) in rows_of(tables, None, after) {
        for column in &table.columns {
            let Some(clause) = column.computed() else {
                continue;
            };
            let value = reckoned(rows, column, &reckons.value(clause, now)?)?;
            let refuse = |why| Breach::new(rows, Why::Value(column.property(), why));
            // Another table may have it be something else.
            if computed
                .get(&column.property())
                .is_some_and(|held| *held != value)
            {
                return Err(refuse(NotStored::Mistyped).into());
            }
            let _same = computed.insert(column.property(), value);
            last = Some((rows, column.property()));
        }
    }
    let Some((rows, property)) = last else {
        return Ok(None);
    };
    let others = record.iter();
    let others = others.filter(|(other, _)| !computed.contains_key(other));
    let mut whole: BTreeMap<_, _> = others
        .map(|(other, value)| (other, value.to_vec()))
        .collect();
    let computed = computed.into_iter();
    whole.extend(computed.filter_map(|(of, value)| Some((of, value?))));
    let is_large = |_| Breach::new(rows, Why::Value(property, NotStored::TooLong)).into();
    Record::of(whole).map(Some).map_err(is_large)
}

/// What a row of the table of `rows` keeps in `column` where that comes to `value`.
fn reckoned(rows: Rows, column: &Column, value: &Value) -> Result<Option<Vec<u8>>, Breach> {
    if *value == Value::Null {
        return Ok(None);
    }
    let bytes = value.to_binary_bytes();
    let refuse = |_| Breach::new(rows, Why::Value(column.property(), NotStored::Mistyped));
    kept_by(column, rows, &bytes.map_err(refuse)?, Column::converted).map(Some)
}

/// What a row of the table of `rows` that keeps `held` does once `column` comes to `value`.
pub(crate) fn worked(
    rows: Rows,
    column: &Column,
    (held, value): (&Record, &Value),
) -> Result<Record, Breach> {
    let comes = reckoned(rows, column, value)?.map(|value| (column.property(), value));
    let others = held.iter();
    let others = others.filter(|(property, _)| *property != column.property());
    let others = others.map(|(property, there)| (property, there.to_vec()));
    let whole = Record::of(others.chain(comes));
    whole.map_err(|_| Breach::new(rows, Why::Value(column.property(), NotStored::TooLong)))
}

/// The properties that those of `tables` that are of `labels` compute.
pub(crate) fn computes(tables: &Tables, labels: &BTreeSet<NodeLabel>) -> BTreeSet<PropertyId> {
    let tables = labels
        .iter()
        .filter_map(|label| tables.get(Rows::Nodes(*label)));
    let columns = tables.flat_map(|table| &table.columns);
    let computed = columns.filter(|column| column.computed().is_some());
    computed.map(Column::property).collect()
}

/// Nothing, unless one of the properties that something `said` to have is computed
/// by one of the `tables` that `after` is in.
pub(crate) fn unsaid(
    tables: &Tables,
    after: Seen<'_>,
    said: &BTreeSet<PropertyId>,
) -> Result<(), Breach> {
    for (rows, table, ..) in rows_of(tables, None, after) {
        let mut columns = table.columns.iter();
        let is_so =
            |column: &&Column| column.computed().is_some() && said.contains(&column.property());
        if let Some(column) = columns.find(is_so) {
            return Err(Breach::new(rows, Why::Fixed(column.property())));
        }
    }
    Ok(())
}

/// What `now`, a row of the table of `rows` that was there before it was
/// declared, keeps once it is as the table says, if it is to keep `whole`, where
/// `reckons` says what is computed of that.
pub(crate) fn adapted<R: Reckons + ?Sized>(
    tables: &Tables,
    rows: Rows,
    (now, mut whole): (Seen<'_>, Record),
    reckons: &R,
) -> Result<Record, R::Error>
where
    R::Error: From<Breach>,
{
    if let Some(converted) = converted(tables.get(rows).and_then(Table::altered), rows, &whole)? {
        whole = converted;
    }
    // What another table says of a value it has had is not asked here.
    let alone = tables.only(|other| other == rows);
    if let Some(typed) = typed(&alone, None, now.keeping(&whole))? {
        whole = typed;
    }
    if let Some(typed) = typed(tables, Some(now), now.keeping(&whole))? {
        whole = typed;
    }
    if let Some(computed) = computed(tables, now.keeping(&whole), reckons)? {
        whole = computed;
    }
    holds(tables, rows, now.keeping(&whole))?;
    Ok(whole)
}

/// What a row of the table of `rows` that keeps `record` is to keep where its
/// `altered` column was of another type; `None` if it has nothing there.
fn converted(
    altered: Option<&Column>,
    rows: Rows,
    record: &Record,
) -> Result<Option<Record>, Breach> {
    let held = altered.and_then(|column| Some((column, record.get(column.property())?)));
    let Some((column, held)) = held else {
        return Ok(None);
    };
    let converted = kept_by(column, rows, held, Column::converted)?;
    let others = record.iter();
    let others = others.filter(|(property, _)| *property != column.property());
    let others = others.map(|(property, value)| (property, value.to_vec()));
    let whole = Record::of(others.chain([(column.property(), converted)]));
    let is_large = |_| Breach::new(rows, Why::Value(column.property(), NotStored::TooLong));
    whole.map(Some).map_err(is_large)
}

/// The properties that one of `tables` has a column for which `seen` is in.
fn declared(tables: &Tables, seen: Seen<'_>) -> BTreeSet<PropertyId> {
    let all = rows_of(tables, None, seen);
    let columns = all.flat_map(|(_, table, ..)| &table.columns);
    columns.map(Column::property).collect()
}

/// A column of `table` that numbers its rows for good, where a row had
/// another number `before` than it has `now`.
fn renumbered(table: &Table, before: &Record, now: &Record) -> Option<PropertyId> {
    let columns = table
        .columns
        .iter()
        .filter(|column| column.giving() == Giving::Refused);
    let mut fixed = columns.map(Column::property);
    fixed.find(|property| {
        let was = before.get(*property);
        was.is_some() && was != now.get(*property)
    })
}

/// The columns of `table` that `record` has nothing for and has to.
fn missing(table: &Table, record: &Record) -> impl Iterator<Item = PropertyId> {
    let required = |column: &&Column| column.need() == Need::Required;
    let is_missing = |property: &PropertyId| record.get(*property).is_none();
    let columns = table.columns.iter().filter(required);
    columns.map(Column::property).filter(is_missing)
}

/// What of a table something does not go with, as far as whoever hears of it
/// knows it by name.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct About {
    /// The schema of the table, if it is not `public`.
    schema: Option<Name>,
    table: Option<Name>,
    part: Option<Blamed>,
    values: Vec<Shown>,
}

/// What a row has in a column, or by a term over its columns.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    name: String,
    column: Option<Column>,
    value: Value,
}

impl Shown {
    /// What the column is called, or the term.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The column; `None` for a term.
    #[must_use]
    pub const fn column(&self) -> Option<&Column> {
        self.column.as_ref()
    }

    /// What it has there: [`Value::Null`] for nothing.
    #[must_use]
    pub const fn value(&self) -> &Value {
        &self.value
    }
}

/// A part of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever says it has words for each"
)]
pub enum Blamed {
    /// A column.
    Column(Name),
    /// A key, an index or a condition.
    Constraint(Name),
    /// A reference, and the table of the rows that it is to.
    Reference(Name, Name),
}

impl About {
    /// `part` of the table of `rows`, by the names in `catalog`.
    fn new(rows: Rows, part: Option<Blamed>, catalog: &Catalog) -> Self {
        let (schema, table) = catalog.parts(&catalog.called(rows));
        Self {
            schema,
            table: Some(table),
            part,
            values: Vec::new(),
        }
    }

    /// What `doubled` is about by the names in `catalog`: which index sees to it, and
    /// the values; `None` where that does not have all of them.
    #[must_use]
    pub fn doubled(doubled: &Doubled, catalog: &Catalog) -> Option<Self> {
        let (id, values) = doubled.told()?;
        let index = catalog.index_of(id)?;
        let rows = Rows::under(index.carriers());
        let table = catalog.table(rows);
        let told = |(part, value): (&Part, Value)| {
            let (name, column) = match part {
                Part::Property(one) => (
                    catalog.property_name(*one)?.to_string(),
                    table.and_then(|table| table.column(*one)).cloned(),
                ),
                Part::Computed(clause) => (clause.term(), None),
            };
            Some(Shown {
                name,
                column,
                value,
            })
        };
        let values = index.by().parts().zip(values.unwrap_or_default());
        let values = values.map(told).collect::<Option<_>>()?;
        let part = Blamed::Constraint(catalog.parts(index.name()).1);
        Some(Self::new(rows, Some(part), catalog).of(values))
    }

    /// It, where a row has `values`.
    fn of(self, values: Vec<Shown>) -> Self {
        Self { values, ..self }
    }

    /// The schema that the table is in.
    #[must_use]
    pub fn schema(&self) -> &str {
        self.schema.as_ref().map_or(PUBLIC, Name::as_str)
    }

    /// What the table is called there.
    #[must_use]
    pub const fn table(&self) -> Option<&Name> {
        self.table.as_ref()
    }

    /// Which part of it.
    #[must_use]
    pub const fn part(&self) -> Option<&Blamed> {
        self.part.as_ref()
    }

    /// What a row has that it is about: under a key or a reference, or in all of the
    /// columns of the table. Nothing where that is not known, or it is about any row
    /// that was there before.
    #[must_use]
    pub fn values(&self) -> &[Shown] {
        &self.values
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeLabel};
    use leaph_gql::Value;
    use leaph_gql::ast::ValueType;
    use leaph_gql_eval::store::NotStored;
    use oleaph_data::{PropertyId, Record};

    use super::{About, Breach, Why, check, holds, stays, typed};
    use crate::catalog::Catalog;
    use crate::catalog::index::entry::Seen;
    use crate::catalog::mark::Mark;
    use crate::catalog::name::Name;
    use crate::catalog::source::Spoken as _;
    use crate::catalog::table::alteration::tests::done;
    use crate::catalog::table::kind::Kind;
    use crate::catalog::table::{Column, Need, Openness, Rows, Table, Tables};

    const PERSON: NodeLabel = NodeLabel::new(1);
    const PAINTED: NodeLabel = NodeLabel::new(2);
    const OTHER: NodeLabel = NodeLabel::new(3);
    const KNOWS: EdgeLabel = EdgeLabel::new(4);
    const ID: PropertyId = PropertyId::new(1);
    const COLOUR: PropertyId = PropertyId::new(2);

    fn column(property: PropertyId, kind: &str, need: Need) -> Column {
        let kind = Kind::new(&ValueType::of(kind).unwrap()).unwrap();
        Column::new(property, kind).needed(need)
    }

    /// `person(id INT32 NOT NULL)` that has no other column, `painted(colour
    /// STRING)` and `knows(id INT32)`, all begun.
    fn tables() -> Tables {
        let since = (&Name::numbered(0), Mark::default());
        let of = |columns| Table::new(columns, Vec::new());
        let person = of(vec![column(ID, "INT32", Need::Required)]).opened(Openness::Strict);
        let painted = of(vec![column(COLOUR, "STRING", Need::Optional)]);
        let knows = of(vec![column(ID, "INT32", Need::Optional)]);
        let all = [
            (Rows::Nodes(PERSON), person),
            (Rows::Nodes(PAINTED), painted),
            (Rows::Edges(KNOWS), knows),
        ];
        all.iter().fold(Tables::default(), |tables, (rows, table)| {
            tables.declare(*rows, table, since).unwrap()
        })
    }

    /// `tables` once person holds, and once it goes.
    fn settled() -> [Tables; 2] {
        let since = (&Name::numbered(0), Mark::default());
        let rows = Rows::Nodes(PERSON);
        let settled = tables().settled(rows, since.1, since).unwrap();
        let leaving = settled.leaving(rows, since).unwrap();
        [settled, leaving]
    }

    fn record(values: &[(PropertyId, Value)]) -> Record {
        let bytes = |value: &Value| value.to_binary_bytes().unwrap();
        let values = values.iter();
        Record::of(values.map(|(property, value)| (*property, bytes(value)))).unwrap()
    }

    fn red() -> (PropertyId, Value) {
        (COLOUR, Value::Text("red".to_owned()))
    }

    fn person(why: Why) -> Breach {
        Breach::new(Rows::Nodes(PERSON), why)
    }

    #[test]
    fn values_come_to_be_of_the_types_of_their_columns() {
        let tables = tables();
        let whole = record(&[(ID, Value::Int32(7)), red()]);
        let given = record(&[(ID, Value::Int64(7)), red()]);
        let new = Seen::Node(&[PERSON], &given);
        assert_eq!(typed(&tables, None, new), Ok(Some(whole.clone())));
        let as_it_is = Seen::Node(&[PERSON], &whole);
        assert_eq!(typed(&tables, None, as_it_is), Ok(None));
        // What it has of no table is its own, and so is what it had before.
        let other = Seen::Node(&[OTHER], &given);
        assert_eq!(typed(&tables, None, other), Ok(None));
        assert_eq!(typed(&tables, Some(new), new), Ok(None));
        assert_eq!(typed(&tables, Some(other), new), Ok(Some(whole)));
        let edge = Seen::Edge(KNOWS, &given);
        assert!(matches!(typed(&tables, None, edge), Ok(Some(_))));
        let long = record(&[(ID, Value::Int64(1 << 40))]);
        let mistyped = record(&[red(), (ID, Value::Text("x".to_owned()))]);
        for (unkept, why) in [
            (long, NotStored::OutOfRange),
            (mistyped, NotStored::Mistyped),
        ] {
            let refused = typed(&tables, None, Seen::Node(&[PERSON], &unkept));
            assert_eq!(refused, Err(person(Why::Value(ID, why))));
        }
    }

    #[test]
    fn a_row_of_two_tables_has_one_value_for_both() {
        let since = (&Name::numbered(0), Mark::default());
        let wide = |kind| Table::new(vec![column(ID, kind, Need::Optional)], Vec::new());
        let given = record(&[(ID, Value::Int64(7))]);
        let both = Seen::Node(&[PERSON, PAINTED], &given);
        for (kind, is_one) in [("INT32", true), ("INT64", false)] {
            let none = Tables::default();
            let one = none.declare(Rows::Nodes(PERSON), &wide("INT32"), since);
            let two = one
                .unwrap()
                .declare(Rows::Nodes(PAINTED), &wide(kind), since);
            let tables = two.unwrap();
            let agreed = typed(&tables, None, both);
            assert_eq!(agreed.is_ok(), is_one, "{kind}: {agreed:?}");
        }
    }

    #[test]
    fn nothing_new_is_at_what_goes_with_its_tables_alone() {
        let [settled, leaving] = settled();
        for labels in [[].as_slice(), &[PERSON], &[PAINTED]] {
            assert_eq!(stays(&settled, labels), Ok(()));
        }
        assert_eq!(stays(&leaving, &[PERSON]), Err(person(Why::Leaving)));
        for labels in [[].as_slice(), &[PAINTED], &[PERSON, PAINTED]] {
            assert_eq!(stays(&leaving, labels), Ok(()));
        }
        assert!(leaving.some_go() && !settled.some_go());
    }

    #[test]
    fn whoever_writes_answers_for_what_they_change() {
        let [settled, leaving] = settled();
        let nothing = record(&[]);
        let one = record(&[(ID, Value::Int32(1))]);
        let painted = record(&[(ID, Value::Int32(1)), red()]);
        let new = Seen::Node(&[PERSON], &one);
        assert_eq!(check(&settled, None, new), Ok(()));
        let null = Err(person(Why::Null(ID)).of(nothing.clone()));
        let bare = Seen::Node(&[PERSON], &nothing);
        assert_eq!(check(&settled, None, bare), null);
        assert_eq!(check(&settled, Some(new), bare), null);
        assert_eq!(check(&settled, Some(Seen::Node(&[], &nothing)), bare), null);
        assert_eq!(check(&settled, Some(bare), bare), Ok(()), "it was so");
        let undeclared = Err(person(Why::Undeclared(COLOUR)));
        let coloured = Seen::Node(&[PERSON], &painted);
        assert_eq!(check(&settled, Some(new), coloured), undeclared);
        assert_eq!(check(&settled, Some(coloured), coloured), Ok(()));
        let both = Seen::Node(&[PERSON, PAINTED], &painted);
        assert_eq!(check(&settled, None, both), Ok(()), "a column of the other");
        // Nothing is a person any more that was none.
        assert_eq!(check(&leaving, None, new), Err(person(Why::Leaving)));
        assert_eq!(check(&leaving, Some(new), new), Ok(()));
        assert_eq!(check(&leaving, Some(new), bare), null);
    }

    #[test]
    fn a_table_holds_of_all_that_is_of_it() {
        let rows = Rows::Nodes(PERSON);
        let nothing = record(&[]);
        let painted = record(&[(ID, Value::Int32(1)), red()]);
        let bare = Seen::Node(&[PERSON], &nothing);
        assert_eq!(holds(&tables(), rows, bare), Err(person(Why::Null(ID))));
        assert_eq!(
            holds(&tables(), rows, Seen::Node(&[OTHER], &nothing)),
            Ok(())
        );
        let coloured = Seen::Node(&[PERSON], &painted);
        let undeclared = Err(person(Why::Undeclared(COLOUR)));
        assert_eq!(holds(&tables(), rows, coloured), undeclared);
        let both = Seen::Node(&[PERSON, PAINTED], &painted);
        assert_eq!(holds(&tables(), rows, both), Ok(()));
        // A column that was dropped leaves some.
        assert_eq!(holds(&settled()[0], rows, coloured), Ok(()));
    }

    #[test]
    fn what_is_about_a_table_says_its_schema() {
        let housed = Catalog::default().house(&Name::new("shop").unwrap());
        let (catalog, plain) = done(&housed.unwrap(), "CREATE TABLE t (id INT)");
        let (catalog, within) = done(&catalog, "CREATE TABLE shop.t (id INT)");
        for (rows, schema) in [(plain, "public"), (within, "shop")] {
            let about = About::new(rows, None, &catalog);
            assert_eq!(about.schema(), schema);
            assert_eq!(about.table().map(Name::as_str), Some("t"));
        }
    }
}
