//! Tables whose rows are what a query said when it was asked last.

use std::collections::BTreeMap;

use leaph_gql::Value;
use leaph_sql::schema::{CreateView, Dropped, FillTable, Filling, RefreshView};

use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::view::{Instead, Virtual};
use crate::catalog::table::{Column, Openness, Rows, Undeclared};
use crate::parsed::defining::views::read_by;
use crate::parsed::defining::{TableChange, Unmade, dependents, free, missing, name, refused};
use crate::parsed::text::{Text, numbered};
use crate::parsed::views::spelt;

/// The most rows that one statement adds.
const AT_ONCE: usize = 1 << 12;

/// A table that is to have the rows that its query has now.
///
/// Only rows go that the query does not say any more, and only those come that it did not
/// say before: what is the same stays as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refill {
    rows: Rows,
    /// What the table is called, and the query for as long as that is asked.
    called: [Name; 2],
    view: Virtual,
}

impl Refill {
    /// What `refresh` does, if that asks a query of `catalog`.
    pub(in crate::parsed::defining) fn of(
        refresh: &RefreshView,
        catalog: &Catalog,
    ) -> Option<Self> {
        if refresh.rows() != Filling::Queried {
            return None;
        }
        let name = Name::new(refresh.name()).ok()?;
        let rows = catalog.rows_called(&name)?;
        let columns = catalog.table(rows)?.columns().iter();
        let columns = columns.map(|column| catalog.property_called(column.property()));
        let view = catalog.filling(rows)?.clone().reading(columns.collect());
        let asked = free(&["refreshed"], |taken| catalog.has_any(taken)).ok()?;
        let called = [catalog.called(rows), asked];
        Some(Self { rows, called, view })
    }

    /// `catalog` while it goes on, which nobody else is to see: the table takes rows, and
    /// its query is read by a name.
    ///
    /// # Errors
    ///
    /// [`Undeclared`], as when the query reads what does not hold yet.
    pub fn begun(&self, catalog: &Catalog) -> Result<Catalog, Undeclared> {
        let [_, asked] = &self.called;
        let open = catalog.open(self.rows, Openness::Strict)?;
        open.show(asked, &self.view, Instead::Stays)
    }

    /// `catalog` once it is done.
    ///
    /// # Errors
    ///
    /// [`Undeclared`].
    pub fn done(&self, catalog: &Catalog) -> Result<Catalog, Undeclared> {
        catalog.open(self.rows, Openness::Kept)
    }

    /// The query for the rows that the table has, by their ids, which it does not tell, and
    /// that for those it is to have, by the names of the catalog that [began](Self::begun).
    #[must_use]
    pub fn queries(&self, begun: &Catalog) -> [Text; 2] {
        let [table, asked] = self.called.each_ref().map(|name| spelt(name, begun));
        let columns = self
            .view
            .listed(|_, column| format!("\"{}\"", column.replace('"', "\"\"")));
        let there = format!("SELECT {columns} FROM {table} ORDER BY _id");
        [there, format!("SELECT * FROM {asked}")].map(Text::sql)
    }

    /// The statements, each with what it is given, that have the table have the rows of
    /// `now` instead of those of `there`, which the [queries](Self::queries) say.
    #[must_use]
    pub fn steps(
        &self,
        [there, now]: [&[Vec<Value>]; 2],
        begun: &Catalog,
    ) -> Vec<(Text, BTreeMap<String, Value>)> {
        let columns = begun
            .table(self.rows)
            .map_or(&[][..], |table| table.columns());
        let mut left: BTreeMap<_, Vec<i64>> = BTreeMap::new();
        for (place, row) in (1..).zip(there) {
            left.entry(key(row)).or_default().push(place);
        }
        let mut new = Vec::new();
        for row in now {
            let row = kept(row, columns);
            if left.get_mut(&key(&row)).and_then(Vec::pop).is_none() {
                new.push(row);
            }
        }
        let gone = left.into_values().flatten().map(Value::Int64);
        let gone: Vec<_> = gone.collect();
        let [table, _] = &self.called;
        let gone = (!gone.is_empty()).then(|| {
            let table = spelt(table, begun);
            // The ids are not told, as a row that is new needs none before it stays.
            let placed =
                format!("SELECT _id AS id, row_number() OVER (ORDER BY _id) AS place FROM {table}");
            let text = format!(
                "DELETE FROM {table} WHERE _id IN (SELECT id FROM ({placed}) AS placed \
                 WHERE place IN (SELECT unnest($1::bigint[])))"
            );
            (Text::sql(text), numbered([Value::List(gone)]))
        });
        let added = self.adding();
        let new = new.chunks(AT_ONCE).map(|new| {
            let rows = new.iter().cloned().map(Value::List).collect();
            let given = BTreeMap::from([("rows".to_owned(), Value::List(rows))]);
            (Text::gql(added.clone()), given)
        });
        gone.into_iter().chain(new).collect()
    }

    /// The statement that adds each of the lists `$rows` as a row.
    fn adding(&self) -> String {
        let quoted = |name: &str| format!("`{}`", name.replace('`', "``"));
        let [table, _] = &self.called;
        let columns = self
            .view
            .listed(|at, column| format!("{}: row[{at}]", quoted(column)));
        format!(
            "FOR row IN $rows INSERT (:{} {{{columns}}})",
            quoted(table.as_str())
        )
    }
}

/// `row` as a table with `columns` keeps it, as far as that can: what cannot be kept is
/// refused once it is written.
fn kept(row: &[Value], columns: &[Column]) -> Vec<Value> {
    let kept = row.iter().zip(columns);
    let kept = kept.map(|(value, column)| {
        let stored = column.stored(value.clone());
        stored.unwrap_or_else(|_| value.clone())
    });
    kept.collect()
}

/// What two rows have in common that are the same.
fn key(row: &[Value]) -> Vec<Option<Vec<u8>>> {
    let bytes = row.iter().map(|value| value.to_binary_bytes().ok());
    bytes.collect()
}

/// What makes the table that `fill` made the materialized view that `view` says.
pub(in crate::parsed::defining) fn made(
    (fill, view): (&FillTable, &CreateView),
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let rows = catalog.rows_called(&name(view.name())?);
    let rows = rows.ok_or_else(|| refused("a view without a table"))?;
    let (view, _) = read_by(view.query(), catalog)?;
    let openness = if fill.rows() == Filling::Queried {
        Openness::Kept
    } else {
        Openness::Blank
    };
    Ok(TableChange::Fill(rows, Box::new(view), openness))
}

/// The table called `view`, if a query fills it.
pub(in crate::parsed::defining) fn called(view: &str, catalog: &Catalog) -> Result<Rows, Unmade> {
    let view = name(view)?;
    let Some(rows) = catalog.rows_called(&view) else {
        let is_view = catalog.view(&view).is_some();
        return Err(if is_view {
            Undeclared::NoQuery(view)
        } else {
            Undeclared::Missing(view)
        }
        .into());
    };
    if catalog.filling(rows).is_none() {
        return Err(Undeclared::NoQuery(view).into());
    }
    Ok(rows)
}

/// What `refresh` makes that asks nothing.
pub(in crate::parsed::defining) fn blank(
    refresh: &RefreshView,
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let rows = called(refresh.name(), catalog)?;
    if refresh.rows() == Filling::Nothing {
        Ok(TableChange::Blank(rows))
    } else {
        Err(refused("a query and a change of a table at once").into())
    }
}

/// What `drop` drops with the table `name`.
pub(in crate::parsed::defining) fn dropped(
    name: &Name,
    drop: &Dropped,
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let otherwise = missing(drop.missing());
    match called(name.as_str(), catalog) {
        Ok(rows) => Ok(TableChange::Drop(
            rows,
            dependents(drop.dependents()),
            otherwise,
        )),
        Err(Unmade::Astray(why @ Undeclared::Missing(_))) => {
            Ok(TableChange::Astray(why, otherwise))
        }
        Err(why) => Err(why),
    }
}
