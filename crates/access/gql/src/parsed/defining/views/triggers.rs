//! Triggers as statements declare them and drop them, and what each does by now.

pub(crate) mod series;

use std::sync::Arc;

use leaph_sql::schema::{
    CreateTrigger, Does, DropTrigger, Firing, Reaction as Says, SchemaChange, Timing, Version,
    recalled,
};
use leaph_sql::{Lowered, SqlError};
use oleaph_data::PropertyId;

use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::view::reactions::{Reaction, Reactions, reactions};
use crate::catalog::table::view::trigger::{Trigger, When};
use crate::catalog::table::{Column, Rows, Table, Undeclared};
use crate::parsed::defining::{
    Schema, TableChange, Unmade, absent, dependents, is_changed_by_hand, missing, name, refused,
};
use crate::parsed::views::{by, spelt};
use crate::parsed::{Text, Unfit};
use crate::plan::given::some;
use crate::plan::lower;

/// What `create` makes.
pub(in crate::parsed::defining) fn made(
    create: &CreateTrigger,
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let of = name(create.table())?;
    let held = catalog.rows_called(&of);
    let Some((rows, table)) = held.and_then(|rows| Some((rows, catalog.table(rows)?))) else {
        return Err(absent(of, catalog)?.into());
    };
    is_changed_by_hand(rows, catalog)?;
    let called = name(create.name())?;
    if !called.is_of_one() {
        return Err(refused("a trigger of this name").into());
    }
    let events = create.firings().iter().map(Firing::event);
    let events: Vec<_> = events.collect();
    let columns = create.firings().iter().flat_map(Firing::columns);
    let columns = columns.map(|column| {
        let property = catalog.property(&name(column)?);
        property.ok_or_else(|| refused("a column whose name has no number"))
    });
    let columns = columns.collect::<Result<Vec<_>, _>>()?;
    let when = create.when().map(|when| {
        let all = table.columns().iter().map(Column::property);
        let reads = all.filter_map(|column| {
            let reads = reads(when, &catalog.property_called(column)).ok()?;
            reads.then_some(column)
        });
        When::new(when.into(), reads.collect())
    });
    let trigger = Trigger::new(called, (&events, columns), name(create.function())?);
    let arguments = create.arguments().iter().map(|told| told.as_str().into());
    let trigger = trigger.meeting(when).telling(arguments).called(
        (create.timing(), create.level()),
        Version::ALL.map(|version| create.table_of(version)),
    );
    // It is read again whenever a row is written by what there is then.
    let again = told(&trigger, rows, catalog).map_err(Unfit::from)?;
    for firing in again.firings() {
        let Does::Row(does) = firing.does() else {
            let series = series::made(&trigger, firing, (rows, catalog));
            let _told = series.transpose()?;
            continue;
        };
        let variables = does.reads().iter();
        let variables = variables.map(|(version, column)| Says::variable(*version, column));
        let variables: Vec<_> = variables.collect();
        let variables = variables.iter().map(String::as_str);
        let _says = lower::reaction(does.value(), variables, &some())?;
    }
    let instead = super::instead(create.there());
    Ok(TableChange::Trigger(rows, Box::new(trigger), instead))
}

/// Whether what is `written` of a row names the column `name`.
fn reads(written: &str, name: &Name) -> Result<bool, SqlError> {
    Ok(recalled(written, [name.as_str(), "\u{1}"])? != written)
}

/// What `drop` takes away.
pub(in crate::parsed::defining) fn dropped(
    drop: &DropTrigger,
    catalog: &Catalog,
) -> Result<TableChange, Unmade> {
    let otherwise = missing(drop.missing());
    let of = name(drop.table())?;
    let Some(rows) = catalog.rows_called(&of) else {
        return Ok(TableChange::Astray(absent(of, catalog)?, otherwise));
    };
    let called = name(drop.name())?;
    if catalog.table(rows).is_none() {
        return Ok(TableChange::Astray(Undeclared::Missing(of), otherwise));
    }
    let dependents = dependents(drop.dependents());
    Ok(TableChange::Untrigger(rows, called, dependents, otherwise))
}

/// What declares `trigger`, one of the table of `rows` in `catalog`.
#[must_use]
pub fn statement(trigger: &Trigger, rows: Rows, catalog: &Catalog) -> String {
    let quoted = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    let table = spelt(&catalog.called(rows), catalog);
    let names = (quoted, |name: &Name| spelt(name, catalog));
    trigger.statement(&table, names, |column| catalog.property_called(column))
}

/// What `trigger`, one of the table of `rows`, is by what there is in `catalog`.
pub(super) fn told(
    trigger: &Trigger,
    rows: Rows,
    catalog: &Catalog,
) -> Result<Box<CreateTrigger>, SqlError> {
    let text = Text::sql(statement(trigger, rows, catalog));
    let lowered = by(&text, catalog)?.lower(&Schema::new(catalog))?;
    if let Lowered::Schema(SchemaChange::CreateTrigger(create)) = lowered {
        Ok(create)
    } else {
        Err(SqlError::SchemaStatement)
    }
}

/// What `trigger`, one of `table`, which is that of `rows`, does in `catalog` before a row is
/// written.
fn reacting(trigger: &Trigger, (rows, table): (Rows, &Table), catalog: &Catalog) -> Vec<Reaction> {
    match told(trigger, rows, catalog) {
        Ok(create) => {
            let firings = create.firings().iter();
            let named = |column: PropertyId| catalog.property_called(column).to_string();
            let firings = firings.filter_map(|firing| Reaction::new(firing, table, named));
            firings.collect()
        }
        Err(why) => {
            let why = Arc::new(why);
            let events = trigger.events();
            let lost = events.map(|event| Reaction::lost(trigger, event, Arc::clone(&why)));
            lost.collect()
        }
    }
}

/// What the triggers of `catalog` do before rows are written, and which tables have others.
pub(crate) fn reacted(catalog: &Catalog) -> Arc<Reactions> {
    reactions(catalog, |rows, table| {
        let triggers = table.triggers().iter();
        let triggers = triggers.filter(|trigger| trigger.timing() == Timing::Before);
        let reactions = triggers.flat_map(|trigger| reacting(trigger, (rows, table), catalog));
        reactions.collect()
    })
}
