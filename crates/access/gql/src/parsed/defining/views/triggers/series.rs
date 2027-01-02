//! What triggers do once a statement is over, as statements that are ready to be done.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::StatementBlock;
use leaph_gql::token::Span;
use leaph_sql::schema::{
    Act as Does, Ask, Firing, Level, Reaction, Reckoning, Series, Stage, TRIGGERED_ROW,
    TRIGGERED_ROWS, TRIGGERED_TABLES, Timing, TriggerEvent, Version,
};
use leaph_sql::{Construct, Doing as Said, Location, SqlError};
use oleaph_data::PropertyId;

use super::{statement, told};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::table::view::reactions::Misfired;
use crate::catalog::table::view::trigger::Trigger;
use crate::catalog::table::{Rows, Table};
use crate::parsed::kept::Kept;
use crate::parsed::prepared::plans::Plans;
use crate::parsed::text::Text;
use crate::parsed::{Body, Keyed, Knowing, Parsed, Read, Unfit};
use crate::plan::change::Drawing;
use crate::plan::given::some;
use crate::plan::lower::{Ending, Purpose, Speech};

/// What each trigger does that was called last, by what declares it.
static KEPT: Kept<Text, Arc<Plans<Vec<Call>>>> = Kept::new();

/// What a trigger does on one event, once a statement is over.
#[derive(Debug, Clone)]
pub(crate) struct Call {
    level: Level,
    event: TriggerEvent,
    /// The columns of which an update is to say something, or any if these are none.
    of: BTreeSet<PropertyId>,
    does: Result<Arc<Told>, Misfired>,
}

impl Call {
    /// What it is called for.
    pub(crate) const fn level(&self) -> Level {
        self.level
    }

    /// Whether it is for `event`, which says something of the columns `written`.
    pub(crate) fn is_for(&self, event: TriggerEvent, written: &BTreeSet<PropertyId>) -> bool {
        let is_of = || self.of.is_empty() || !self.of.is_disjoint(written);
        self.event == event && (event != TriggerEvent::Update || is_of())
    }

    /// What it does.
    ///
    /// # Errors
    ///
    /// [`Misfired`].
    pub(crate) fn does(&self) -> Result<Arc<Told>, Misfired> {
        self.does.clone()
    }
}

/// What is done for a row, or once: what is known is some fields, to which each step adds.
#[derive(Debug)]
pub(crate) struct Told {
    /// What the trigger is called.
    pub trigger: Name,
    /// The condition of the rows that it is about, if it is not about all.
    pub when: Option<Reckoning>,
    /// The field that each column is at first which it reads, of what the row was or is.
    pub reads: Vec<(String, Version, PropertyId)>,
    /// Of which versions it reads the tables of all rows, and what their columns are called.
    pub tables: Vec<(Version, Vec<(String, PropertyId)>)>,
    /// What is done, in order.
    pub steps: Vec<Step>,
    /// The tables that it reads, those of which it changes rows that are there, and those that
    /// what it adds is held against.
    pub looks_at: BTreeSet<Rows>,
}

/// One of the things that are done.
#[derive(Debug)]
pub(crate) enum Step {
    /// Something is computed of what is known.
    Reckon(Reckoning),
    /// The graph is asked or changed.
    Ask(Box<Asking>),
    /// A loop begins for all that is known.
    Begin,
    /// Another turn of it begins with the next step for what has this field true. Once there is
    /// none, the loop is over, and the step of this place is next.
    Turn(String, usize),
    /// The step of this place is next, which begins another turn.
    Again(usize),
}

/// A statement for a list of records.
#[derive(Debug)]
pub(crate) struct Asking {
    /// What SQL has of it.
    pub ask: Ask,
    /// The same as a query.
    pub parsed: Parsed,
    pub act: Act,
    /// What it does to which tables, be there rows or none.
    pub doings: Vec<Doing>,
}

/// What a statement does to the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    /// Nothing, and nobody hears of it.
    Look,
    /// It has others told of something, or goes on with a sequence.
    Tell,
    /// It adds rows to this table, whatever is there.
    Add(Rows),
    /// Anything else.
    Change,
}

/// What a statement does to a table.
#[derive(Debug, Clone)]
pub(crate) struct Doing {
    pub rows: Rows,
    pub event: TriggerEvent,
    /// The columns that an update says something of.
    pub columns: BTreeSet<PropertyId>,
}

/// What the triggers of the table of `rows` do by `catalog` once a statement is over, in the
/// order in which they are called.
pub(crate) fn calls(rows: Rows, catalog: &Catalog) -> Vec<Call> {
    let triggers = catalog.table(rows).into_iter().flat_map(Table::triggers);
    let after = triggers.filter(|trigger| trigger.timing() == Timing::After);
    let calls = after.flat_map(|trigger| {
        let text = Text::sql(statement(trigger, rows, catalog));
        let Ok(made) = KEPT.by(&text, || Ok::<_, Infallible>(Arc::default()));
        let Ok(calls) = made.by(catalog, || {
            Ok::<_, Infallible>(called(trigger, rows, catalog))
        });
        calls.to_vec()
    });
    calls.collect()
}

/// What `trigger`, one of the table of `rows`, does on each of its events.
fn called(trigger: &Trigger, rows: Rows, catalog: &Catalog) -> Vec<Call> {
    let called = |event, does| Call {
        level: trigger.level(),
        event,
        of: trigger.of().collect(),
        does,
    };
    let create = match told(trigger, rows, catalog) {
        Ok(create) => create,
        Err(why) => {
            let misfired = Misfired::new(trigger.name(), Arc::new(why));
            let lost = trigger.events();
            return lost
                .map(|event| called(event, Err(misfired.clone())))
                .collect();
        }
    };
    let firings = create.firings().iter().filter_map(|firing| {
        let does = made(trigger, firing, (rows, catalog))?;
        let does = does.map_err(|why| Misfired::new(trigger.name(), Arc::new(said(why))));
        Some(called(firing.event(), does.map(Arc::new)))
    });
    firings.collect()
}

/// `why` a statement of a trigger has no plan, in SQL.
fn said(why: Unfit) -> SqlError {
    if let Unfit::Sql(why) = why {
        why
    } else {
        SqlError::Unsupported {
            construct: Construct::Trigger,
            at: Location::START,
        }
    }
}

/// What `firing` of `trigger`, one of the table of `rows` in `catalog`, does once a statement is
/// over, if that is anything.
pub(super) fn made(
    trigger: &Trigger,
    firing: &Firing,
    (rows, catalog): (Rows, &Catalog),
) -> Option<Result<Told, Unfit>> {
    let leaph_sql::schema::Does::Series(series) = firing.does() else {
        return None;
    };
    Some(ready(trigger.name(), series, (rows, catalog)))
}

/// What `series` of the trigger of this name does.
fn ready(trigger: Name, series: &Series, (rows, catalog): (Rows, &Catalog)) -> Result<Told, Unfit> {
    let table = catalog.table(rows).into_iter();
    let columns = table.flat_map(Table::columns).map(|column| {
        let property = column.property();
        (catalog.property_called(property).to_string(), property)
    });
    let columns: Vec<_> = columns.collect();
    let reads = series.reads().iter().filter_map(|(version, name)| {
        let (_, property) = columns.iter().find(|(known, _)| known == name)?;
        Some((Reaction::variable(*version, name), *version, *property))
    });
    let tables = series.tables().iter();
    let mut steps = Vec::new();
    add(&mut steps, series.stages(), catalog)?;
    let mut looks_at: BTreeSet<_> = series
        .looks_at()
        .iter()
        .filter_map(|name| table_of(name, catalog))
        .collect();
    for step in &steps {
        if let Step::Ask(asking) = step
            && let Act::Add(added) = asking.act
        {
            let held = catalog.table(added).into_iter();
            let references = held.flat_map(Table::references);
            looks_at.extend(references.map(|reference| Rows::Nodes(reference.to())));
        }
    }
    Ok(Told {
        trigger,
        when: series.when().cloned(),
        reads: reads.collect(),
        tables: tables.map(|version| (*version, columns.clone())).collect(),
        steps,
        looks_at,
    })
}

/// Adds what `stages` do to `steps`.
fn add(steps: &mut Vec<Step>, stages: &[Stage], catalog: &Catalog) -> Result<(), Unfit> {
    for stage in stages {
        match stage {
            Stage::Reckon(reckoning) => steps.push(Step::Reckon(reckoning.clone())),
            Stage::Ask(ask) => steps.push(Step::Ask(Box::new(asking(ask, catalog)?))),
            Stage::Loop(turns) => {
                steps.push(Step::Begin);
                let turn = steps.len();
                steps.push(Step::Turn(turns.again().to_owned(), turn));
                add(steps, turns.stages(), catalog)?;
                steps.push(Step::Again(turn));
                let after = steps.len();
                if let Some(Step::Turn(_, end)) = steps.get_mut(turn) {
                    *end = after;
                }
            }
        }
    }
    Ok(())
}

/// The table that SQL has as `name`.
fn table_of(name: &str, catalog: &Catalog) -> Option<Rows> {
    catalog.rows_called(&Name::new(name).ok()?)
}

/// `ask` as a query that has a plan by `catalog`.
fn asking(ask: &Ask, catalog: &Catalog) -> Result<Asking, Unfit> {
    let ending = if ask.gives().is_empty() && ask.count().is_none() {
        Ending::Silent
    } else {
        Ending::Result
    };
    let keyed = Keyed {
        speech: Speech::Sql,
        knowing: Knowing::Tables,
        block: StatementBlock {
            span: Span::DUMMY,
            first: ask.statement().clone(),
            next: Vec::new(),
        },
        ending,
        plans: Plans::default(),
    };
    let parsed = Parsed {
        read: Arc::new(Read {
            text: Text::gql(""),
            body: Body::Keyed(Box::new(keyed)),
            prepared: Plans::default(),
        }),
        lease: None,
    };
    // It is known here whether it can be done, and with what.
    let fields = ask.reads().iter().map(|field| {
        let number = (field == TRIGGERED_ROW).then_some(Value::Int64(0));
        (field.clone(), number.unwrap_or(Value::Null))
    });
    let record = Value::Record(fields.collect());
    let rows = (TRIGGERED_ROWS.to_owned(), Value::List(vec![record]));
    let tables = TRIGGERED_TABLES.map(|name| (name.to_owned(), Value::List(Vec::new())));
    let given: BTreeMap<_, _> = some().into_iter().chain([rows]).chain(tables).collect();
    let prepared = parsed.prepared_for(Purpose::Change(ending), catalog, &given)?;
    let tells = |drawing: &Drawing| !matches!(drawing, Drawing::Uuid(_) | Drawing::Fraction);
    let mut steps = prepared.lowered.plan.steps.iter();
    let act = match ask.act() {
        Does::Look if steps.any(|step| step.draws_any(tells)) => Act::Tell,
        Does::Look => Act::Look,
        Does::Add(name) => table_of(name, catalog).map_or(Act::Change, Act::Add),
        Does::Change => Act::Change,
    };
    Ok(Asking {
        ask: ask.clone(),
        parsed,
        act,
        doings: doings(ask.doings(), catalog),
    })
}

/// What is `said` to be done to the tables of `catalog`.
fn doings(said: &[Said], catalog: &Catalog) -> Vec<Doing> {
    let doings = said.iter().filter_map(|doing| {
        let columns = doing.columns().iter();
        let columns = columns.filter_map(|name| catalog.property(&Name::new(name).ok()?));
        Some(Doing {
            rows: table_of(doing.table(), catalog)?,
            event: doing.event(),
            columns: columns.collect(),
        })
    });
    doings.collect()
}

/// What `parsed` does to the tables of `catalog`, be there rows that it does that to or none:
/// nothing is known of a query in GQL.
pub(crate) fn done(parsed: &Parsed, catalog: &Catalog) -> Vec<Doing> {
    match &parsed.read.body {
        Body::Planned(..) | Body::Keyed(..) => Vec::new(),
        Body::Sql(sql) => doings(&sql.parsed.doings(), catalog),
    }
}
