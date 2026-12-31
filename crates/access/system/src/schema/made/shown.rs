//! The views that a catalog declares.

use leaph_sql::Column as Returned;
use oleaph_gql::{Catalog, Name, Parsed, Regard, Rows, Shape as Returning, Table, Virtual};

use super::Ground;
use crate::home::Placed;
use crate::kind::Kind;
use crate::object::Oid;
use crate::said::quoted;
use crate::scalar::Scalar;
use crate::schema::column::Column;
use crate::schema::enumerated::Labels;
use crate::schema::relation::{Relation, Shape};
use crate::schema::view::View;

/// The view `made` of the catalog of `ground`, called `name`, where `tables` are
/// what there is besides views.
pub(super) fn shown(
    (name, made): (&Name, &Virtual),
    ground: Ground<'_>,
    tables: &[Relation],
) -> Option<Relation> {
    let (shape, view) = asking(made, (name, made.columns()), ground, tables)?;
    let columns = made.columns().iter().zip(columns(&shape.columns, ground));
    let columns = columns.map(|(called, of)| of.elsewhere(of.number(), called.as_str().to_owned()));
    let known = (Oid::since(made.since())?, ground.placed(name));
    Some(Relation::new(known, columns.collect(), Shape::View(view)))
}

/// The query that fills `table`, that of `rows` in the catalog of `ground`, if one does,
/// where `tables` are all that there are.
pub(super) fn filling(
    (rows, table): (Rows, &Table),
    ground: Ground<'_>,
    tables: &[Relation],
) -> Option<View> {
    let catalog = ground.catalog;
    let made = catalog.filling(rows)?;
    let columns = table.columns().iter();
    let columns = columns.map(|column| catalog.property_called(column.property()));
    let columns: Vec<_> = columns.collect();
    let of = (&catalog.called(rows), &*columns);
    asking(made, of, ground, tables).map(|(_, view)| view)
}

/// What the query of `made` returns, and that as the view of this name and with these
/// columns.
fn asking(
    made: &Virtual,
    (name, called): (&Name, &[Name]),
    ground: Ground<'_>,
    tables: &[Relation],
) -> Option<(Returning, View)> {
    let catalog = ground.catalog;
    // It was read when it was made, and what it reads stays as it was.
    let shape = Parsed::sql(made.query()).ok()?.shape(catalog).ok()?;
    let own = shape.columns.iter().map(|column| column.name.as_str());
    let query = if own.eq(called.iter().map(Name::as_str)) {
        made.query().to_owned()
    } else {
        let names = called.iter().map(|column| quoted(column.as_str()));
        let names: Vec<_> = names.collect();
        let (query, whole) = (made.query(), quoted(&ground.own(name)));
        format!("SELECT * FROM ({query}) AS {whole} ({})", names.join(", "))
    };
    let mut reads = Vec::new();
    for (source, known) in made.sources() {
        let read = known.iter().filter(|(_, how)| *how == Regard::Read);
        let read: Vec<_> = read.map(|(column, _)| column.as_str()).collect();
        // Every one that was there is there.
        let (of, mut numbers) = numbered((source, &read), catalog, tables)?;
        if numbers.is_empty() {
            numbers.push(0);
        }
        reads.extend(numbers.into_iter().map(|number| (of, number)));
    }
    Some((shape, View::new(ground.searched.asked(query), reads)))
}

/// The columns of what `query` returns, over what the catalog of `ground` declares.
pub(super) fn returned(query: &str, ground: Ground<'_>) -> Option<Vec<Column>> {
    let shape = Parsed::sql(query).ok()?.shape(ground.catalog).ok()?;
    Some(columns(&shape.columns, ground).collect())
}

/// `returned` as columns.
fn columns<'r>(returned: &'r [Returned], ground: Ground<'r>) -> impl Iterator<Item = Column> + 'r {
    (1..).zip(returned).map(move |(number, returned)| {
        let labels = Labels::of_type(&returned.value_type, ground.types);
        Column::new(number, returned.name.clone(), kind(returned)).labelled(labels)
    })
}

/// What `source` is known by, and which of its columns `read` are.
fn numbered(
    (source, read): (&Name, &[&str]),
    catalog: &Catalog,
    tables: &[Relation],
) -> Option<(Oid, Vec<i16>)> {
    if let Some((_, view)) = catalog.view(source) {
        let columns = (1..).zip(view.columns());
        let columns = columns.filter(|(_, column)| read.contains(&column.as_str()));
        let numbers = columns.map(|(number, _)| number);
        return Some((Oid::since(view.since())?, numbers.collect()));
    }
    let placed = Placed::of(source, catalog);
    let table = tables.iter().find(|table| *table.placed() == placed)?;
    let columns = table.columns().iter();
    let columns = columns.filter(|column| read.contains(&column.name()));
    Some((table.id(), columns.map(Column::number).collect()))
}

/// The type of what a query returns in a column.
fn kind(returned: &Returned) -> Kind {
    let of_system = returned.system.map(Kind::from);
    let known = of_system.or_else(|| Kind::of_type(&returned.value_type));
    known.unwrap_or(Kind::one(Scalar::Text))
}
