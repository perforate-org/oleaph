//! What triggers do once a statement is over, in the same transaction.
//!
//! SQL has each of them called for one row after another, and what one does may have others
//! called before the next step of its own. So there are statements within statements, which are
//! kept here as a pile of what is still to be done and take nothing of the stack.
//!
//! Where nobody can tell the difference, each step is done for all rows at once
//! ([`Afterwards::is_together`]): a statement that wrote many rows then has as many others follow
//! as its triggers have steps, and not as many times more as there are rows.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::mem;
use std::ptr;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use leaph_gql::Value;
use leaph_sql::schema::{
    Level, TRIGGERED_ROW, TRIGGERED_ROWS, TRIGGERED_TABLES, TriggerEvent, Version,
};
use leaph_sql::{Construct, Location, SqlError};
use oleaph_data::{PropertyId, Record};
use oleaph_shares::Lease;

use super::edit::Edit;
use crate::catalog::Catalog;
use crate::catalog::table::Rows;
use crate::catalog::table::view::reactions::Misfired;
use crate::parsed::defining::views::triggers::series::{
    Act, Asking, Call, Doing, Step, Told, calls,
};
use crate::plan::given::of_session;
use crate::query::answer::{Answered, Unplaced};
use crate::run::change::reckon::{Fields, reckoned, value_of};
use crate::run::eval::turning::Toil;
use crate::run::facts::Facts;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::facts::witnessed::Event;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::{Broken, Run, apart};

/// How many statements may follow within one another: more are taken for some without an end.
const DEEPEST: usize = 1000;

/// What a statement comes to, as it is done.
pub(super) type Acting<'a, G> =
    BoxFuture<'a, Result<Answered<Unplaced>, Broken<<G as Graph>::Error>>>;

/// Whoever does the statements of triggers.
pub(super) trait Doer: Sync {
    /// The names that they go by.
    fn names(&self) -> &Catalog;

    /// Whether `edit`, which goes by these names, says nothing that is not theirs to know.
    fn knows(&self, edit: &Edit) -> bool;

    /// Does `edit`, which was given these parameters, to what `run` knows, before any trigger does
    /// something about that.
    fn act<'a, G: Graph>(
        &'a self,
        edit: (&'a Edit, &'a BTreeMap<String, Value>),
        run: &'a mut Run<'_, G>,
    ) -> Acting<'a, G>;
}

/// Someone who sees all of a graph and may change it, by the names in this.
pub(super) struct Everyone<'c>(&'c Catalog);

impl<'c> Everyone<'c> {
    /// Them, by the names in `catalog`.
    pub(super) const fn by(catalog: &'c Catalog) -> Self {
        Self(catalog)
    }
}

impl Doer for Everyone<'_> {
    fn names(&self) -> &Catalog {
        self.0
    }

    fn knows(&self, _edit: &Edit) -> bool {
        true
    }

    fn act<'a, G: Graph>(
        &'a self,
        (edit, _): (&'a Edit, &'a BTreeMap<String, Value>),
        run: &'a mut Run<'_, G>,
    ) -> Acting<'a, G> {
        Box::pin(async move {
            let mut found = edit.found(run.taken()).await?;
            found.conform().await?;
            let answer = found.unplaced(self.0).await?;
            *run = found.into_run();
            Ok(answer)
        })
    }
}

/// What a trigger still has to do, for some rows or for none.
#[derive(Debug)]
struct Job {
    told: Arc<Told>,
    /// The place of its next step.
    next: usize,
    /// What is known of each row, or at all where it is for none.
    records: Vec<Fields>,
    /// What is known of those that the loops under way are over for, each in its place among all
    /// that the loop began with.
    over: Vec<Vec<Option<Fields>>>,
    tables: Tables,
}

/// The tables of all rows that the statements of a trigger read, by the parameters for them.
type Tables = Arc<[(String, Value)]>;

/// What is still to be done after one statement, in order.
#[derive(Debug)]
struct Due {
    jobs: VecDeque<Job>,
    /// The memory for it.
    _lease: Lease,
}

/// What is made to be done after one statement.
#[derive(Default)]
struct Made {
    jobs: VecDeque<Job>,
    /// What each of the triggers reads of all rows, which its jobs have in common.
    tables: Vec<(Arc<Told>, Tables)>,
}

/// What is done to rows of a table, in the order in which triggers hear of it.
type Kind = (Rows, Reverse<TriggerEvent>);

/// Everything that a statement did to rows, and to which tables, with the columns that it wrote,
/// in the order in which triggers hear of these.
struct Wrote {
    events: Vec<Event>,
    /// What the statement says that it does, whatever else goes with that.
    said: BTreeSet<(Rows, TriggerEvent)>,
    kinds: BTreeMap<Kind, BTreeSet<PropertyId>>,
}

/// What is done after one statement of somebody.
pub(super) struct Afterwards<'a, D> {
    doer: &'a D,
    /// All of the names.
    whole: &'a Catalog,
    /// When, where and by whom it is asked.
    given: BTreeMap<String, Value>,
    /// What the triggers do of each table that something was done to or may be.
    calls: BTreeMap<Rows, Vec<Call>>,
    /// The turns that their loops made.
    toil: Toil,
}

impl<'a, D: Doer> Afterwards<'a, D> {
    /// Has triggers do what they do after `edit`, which is over and left the graph as `run` has
    /// it, by the names in `whole`, each of their statements as `doer` does it.
    pub(super) async fn of<G: Graph>(
        edit: &Edit,
        run: &mut Run<'_, G>,
        (doer, whole): (&'a D, &'a Catalog),
    ) -> Result<(), Broken<G::Error>> {
        if run.known().facts().reactions().follow() {
            let given = edit.given();
            let mut after = Self::new(doer, whole, given.all());
            let doings = edit.doings(whole);
            apart(|| after.follow(run, &doings)).await?;
            *run = run.taken().given(given);
        }
        Ok(())
    }

    /// What is done as `doer` does it in a graph that has the names in `whole`, after a statement
    /// that was `given` these parameters.
    fn new(doer: &'a D, whole: &'a Catalog, given: &BTreeMap<String, Value>) -> Self {
        Self {
            doer,
            whole,
            given: of_session(given),
            calls: BTreeMap::new(),
            toil: Toil::default(),
        }
    }

    /// Does all that is to be done after a statement that did `doings` and left the graph as `run`
    /// has it.
    async fn follow<G: Graph>(
        &mut self,
        run: &mut Run<'_, G>,
        doings: &[Doing],
    ) -> Result<(), Broken<G::Error>> {
        let mut pile = vec![self.due(run, doings)?];
        while let Some(mut due) = pile.pop() {
            let Some(mut job) = due.jobs.pop_front() else {
                continue;
            };
            let told = Arc::clone(&job.told);
            let Some(step) = told.steps.get(job.next) else {
                pile.push(due);
                continue;
            };
            job.next = job.next.saturating_add(1);
            let next = match step {
                Step::Reckon(reckoning) => {
                    let says = (reckoning.value(), reckoning.reads());
                    let all = reckoned(run.known().facts(), says, job.records.iter())?;
                    job.learn(all);
                    None
                }
                Step::Ask(asking) => self.ask(run, &mut job, asking).await?,
                Step::Begin => {
                    job.over.push(vec![None; job.records.len()]);
                    None
                }
                Step::Turn(again, end) => {
                    self.toil.turn()?;
                    job.turn(again, *end);
                    None
                }
                Step::Again(turn) => {
                    job.next = *turn;
                    None
                }
            };
            due.jobs.push_front(job);
            pile.push(due);
            pile.extend(next);
            if pile.len() > DEEPEST {
                return Err(Fault::TooDeep.into());
            }
        }
        Ok(())
    }

    /// Does `asking` for what `job` is about, and says what is to be done after that, if it did
    /// anything.
    async fn ask<G: Graph>(
        &mut self,
        run: &mut Run<'_, G>,
        job: &mut Job,
        asking: &Asking,
    ) -> Result<Option<Due>, Broken<G::Error>> {
        let Some(rows) = job.rows(asking) else {
            return Ok(None);
        };
        let mut given = self.given.clone();
        given.extend(job.tables.iter().cloned());
        let _none = given.insert(TRIGGERED_ROWS.to_owned(), rows);
        let edit = Edit::new(&asking.parsed, self.doer.names(), &given).ok();
        let edit = edit.filter(|edit| self.doer.knows(edit)).ok_or_else(|| {
            let why = SqlError::Unsupported {
                construct: Construct::Trigger,
                at: Location::START,
            };
            Fault::Misfired(Misfired::new(job.told.trigger.clone(), Arc::new(why)))
        })?;
        let answered = self.doer.act((&edit, &given), run).await?;
        let (Answered::Named(answer) | Answered::Numbered(answer)) = answered;
        job.hear(asking, answer.into_rows());
        let due = self.due(run, &asking.doings)?;
        Ok((!due.jobs.is_empty()).then_some(due))
    }

    /// What is to be done after a statement that did `doings` and left the graph as `run` has it.
    fn due<G: Graph>(
        &mut self,
        run: &mut Run<'_, G>,
        doings: &[Doing],
    ) -> Result<Due, Broken<G::Error>> {
        let wrote = Wrote::new(run.known().facts_mut().witnessed(), doings);
        self.hear(wrote.kinds.keys().map(|(rows, _)| *rows).collect());
        let Made { jobs, tables } = self.made(run.known().facts(), &wrote)?;
        let records = jobs.iter().flat_map(|job| &job.records);
        let tables = tables.iter().flat_map(|(_, tables)| tables.iter());
        let held = tables.map(|(_, table)| table);
        let held = held.chain(records.flat_map(BTreeMap::values));
        let lease = run.take(Weigh::weigh_all(held))?;
        Ok(Due {
            jobs,
            _lease: lease,
        })
    }

    /// Knows what the triggers of `tables` do, and those of any that these may add rows to.
    fn hear(&mut self, mut tables: Vec<Rows>) {
        while let Some(rows) = tables.pop() {
            if self.calls.contains_key(&rows) {
                continue;
            }
            let calls = calls(rows, self.whole);
            let does = calls.iter().filter_map(|call| call.does().ok());
            for told in does {
                tables.extend(told.asks().filter_map(|asking| asking.act.added()));
            }
            let _none = self.calls.insert(rows, calls);
        }
    }

    /// What the triggers of the table of `rows` that are called for this do on `event`, of which
    /// these are `written`.
    fn calls<'s>(
        &'s self,
        (rows, level): (Rows, Level),
        event: TriggerEvent,
        written: &'s BTreeSet<PropertyId>,
    ) -> impl Iterator<Item = &'s Call> {
        let calls = self.calls.get(&rows).into_iter().flatten();
        calls.filter(move |call| call.level() == level && call.is_for(event, written))
    }

    /// What is to be done about what a statement `wrote`, in order.
    ///
    /// What others have go or change is told of once all is that the statement says.
    fn made(&self, facts: &Facts, wrote: &Wrote) -> Result<Made, Fault> {
        let is_said = |of| wrote.said.contains(&of);
        let events = wrote.events.iter();
        let (said, others): (Vec<_>, _) = events.partition(|one| is_said((one.rows, one.done)));
        let kinds = wrote.kinds.keys().copied();
        let (kinds, rest): (Vec<_>, _) =
            kinds.partition(|(rows, Reverse(event))| is_said((*rows, *event)));
        let mut made = Made::default();
        self.make((facts, wrote), (&said, kinds), &mut made)?;
        self.make((facts, wrote), (&others, rest), &mut made)?;
        Ok(made)
    }

    /// Adds what is to be done about these `events` and `kinds` of them, among all that it `wrote`,
    /// to what is `made`.
    fn make(
        &self,
        (facts, wrote): (&Facts, &Wrote),
        (events, kinds): (&[&Event], Vec<Kind>),
        made: &mut Made,
    ) -> Result<(), Fault> {
        for (call, about) in self.for_rows(events) {
            let told = call.does().map_err(Fault::Misfired)?;
            let records = about.iter().map(|event| told.of(event));
            let records = records.collect::<Result<_, _>>()?;
            let Some(first) = about.first() else { continue };
            made.add(facts, (told, records), (wrote, (first.rows, first.done)))?;
        }
        for kind in kinds {
            let (rows, Reverse(event)) = kind;
            let Some(written) = wrote.kinds.get(&kind) else {
                continue;
            };
            for call in self.calls((rows, Level::Statement), event, written) {
                let told = call.does().map_err(Fault::Misfired)?;
                made.add(facts, (told, vec![Fields::new()]), (wrote, (rows, event)))?;
            }
        }
        Ok(())
    }

    /// Each call for rows that `events` were done to, with those that it is about.
    fn for_rows<'s>(&'s self, events: &[&'s Event]) -> Vec<(&'s Call, Vec<&'s Event>)> {
        let all = events.iter().copied().flat_map(|event| {
            let calls = self.calls((event.rows, Level::Row), event.done, &event.written);
            calls.map(move |call| (call, event))
        });
        let all: Vec<_> = all.collect();
        let mut together: Vec<(&Call, Vec<&Event>)> = Vec::new();
        for (call, event) in &all {
            match together.iter_mut().find(|(one, _)| ptr::eq(*one, *call)) {
                Some((_, about)) => about.push(event),
                None => together.push((call, vec![event])),
            }
        }
        if self.is_together(together.iter().map(|(call, _)| *call)) {
            together
        } else {
            let each = all.into_iter().map(|(call, event)| (call, vec![event]));
            each.collect()
        }
    }

    /// Whether it is the same to do each step of all of `calls` for all rows at once as it is to
    /// do all of them for one row after another.
    ///
    /// It is as long as they only add rows, no two to the same table, and none reads one of those
    /// or holds what it adds against it. At most one has others told of something, in the order
    /// of the rows then, and none does either turn after turn. What is called for the rows that are added has to be so too; a trigger
    /// that is called once for a statement tells how many of these there are.
    fn is_together<'s>(&'s self, calls: impl Iterator<Item = &'s Call>) -> bool {
        let none = BTreeSet::new();
        let mut added = BTreeSet::new();
        let mut looks_at = BTreeSet::new();
        let mut tells = 0_usize;
        let mut ahead: Vec<_> = calls.collect();
        while let Some(call) = ahead.pop() {
            let Ok(told) = call.does() else { return false };
            looks_at.extend(&told.looks_at);
            let acts = || told.asks().map(|asking| asking.act);
            tells = tells.saturating_add(acts().filter(|act| *act == Act::Tell).count());
            if acts().any(|act| act == Act::Change) || told.adds_by_turns() {
                return false;
            }
            let of = |rows, level| self.calls((rows, level), TriggerEvent::Insert, &none);
            let mut adds = acts().filter_map(Act::added);
            if adds.any(|rows| !added.insert(rows) || of(rows, Level::Statement).next().is_some()) {
                return false;
            }
            ahead.extend(
                acts()
                    .filter_map(Act::added)
                    .flat_map(|rows| of(rows, Level::Row)),
            );
        }
        tells <= 1 && added.is_disjoint(&looks_at)
    }
}

impl Act {
    /// The table that it adds rows to, if that is what it does.
    const fn added(self) -> Option<Rows> {
        match self {
            Self::Add(rows) => Some(rows),
            Self::Look | Self::Tell | Self::Change => None,
        }
    }
}

impl Told {
    /// The statements among its steps.
    fn asks(&self) -> impl Iterator<Item = &Asking> {
        self.steps.iter().filter_map(|step| match step {
            Step::Ask(asking) => Some(&**asking),
            Step::Reckon(_) | Step::Begin | Step::Turn(..) | Step::Again(_) => None,
        })
    }

    /// Whether a loop of it adds rows or has others told of something, turn after turn.
    fn adds_by_turns(&self) -> bool {
        let mut loops = 0_usize;
        self.steps.iter().any(|step| {
            match step {
                Step::Begin => loops = loops.saturating_add(1),
                Step::Again(_) => loops = loops.saturating_sub(1),
                Step::Reckon(_) | Step::Turn(..) => {}
                Step::Ask(asking) => return loops > 0 && asking.act != Act::Look,
            }
            false
        })
    }

    /// What is known at first of the row that `event` was done to.
    fn of(&self, event: &Event) -> Result<Fields, Fault> {
        let reads = self.reads.iter().map(|(name, version, property)| {
            let value = value_of(event.record(*version), *property)?;
            Ok((name.clone(), value))
        });
        reads.collect()
    }
}

impl Wrote {
    /// That of a statement that did `events` and `doings`.
    fn new(events: Vec<Event>, doings: &[Doing]) -> Self {
        let mut kinds: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        let done = events.iter().map(|one| (one.rows, one.done, &one.written));
        let said = doings.iter().map(|one| (one.rows, one.event, &one.columns));
        for (rows, event, written) in done.chain(said) {
            kinds
                .entry((rows, Reverse(event)))
                .or_default()
                .extend(written);
        }
        let all = doings.iter().map(|one| (one.rows, one.event));
        Self {
            events,
            said: all.collect(),
            kinds,
        }
    }

    /// What `told` reads of all rows, where the event `of` was done to them.
    fn tables(&self, told: &Told, of: (Rows, TriggerEvent)) -> Result<Tables, Fault> {
        let tables = told.tables.iter().map(|(version, columns)| {
            let events = self.events.iter();
            let events = events.filter(|one| (one.rows, one.done) == of);
            let rows = events.filter_map(|one| one.record(*version));
            let rows = rows.map(|record| row(record, columns));
            let rows = rows.collect::<Result<_, _>>()?;
            let [old, new] = TRIGGERED_TABLES;
            let name = match version {
                Version::Old => old,
                Version::New => new,
            };
            Ok((name.to_owned(), Value::List(rows)))
        });
        tables.collect()
    }
}

impl Made {
    /// Adds what is `told` to be done about those of `records` that it is for, if it is for any,
    /// where `wrote` has the event `of` done to the table of these rows.
    fn add(
        &mut self,
        facts: &Facts,
        (told, mut records): (Arc<Told>, Vec<Fields>),
        (wrote, of): (&Wrote, (Rows, TriggerEvent)),
    ) -> Result<(), Fault> {
        if let Some(when) = &told.when {
            let all = reckoned(facts, (when.value(), when.reads()), records.iter())?;
            let mut all = all.into_iter();
            records.retain(|_| all.next() == Some(Value::Bool(true)));
        }
        if records.is_empty() {
            return Ok(());
        }
        let mut known = self.tables.iter();
        let known = known.find(|(theirs, _)| Arc::ptr_eq(theirs, &told));
        let tables = if let Some((_, tables)) = known {
            Arc::clone(tables)
        } else {
            let tables = wrote.tables(&told, of)?;
            self.tables.push((Arc::clone(&told), Arc::clone(&tables)));
            tables
        };
        self.jobs.push_back(Job {
            told,
            next: 0,
            records,
            over: Vec::new(),
            tables,
        });
        Ok(())
    }
}

/// `record`, as one of the values of `columns` by what they are called.
fn row(record: &Record, columns: &[(String, PropertyId)]) -> Result<Value, Fault> {
    let fields = columns.iter().map(|(name, property)| {
        let value = value_of(Some(record), *property)?;
        Ok::<_, Fault>((name.clone(), value))
    });
    Ok(Value::Record(fields.collect::<Result<_, _>>()?))
}

/// Whether `asking` is for what is known in `record`.
fn is_asked(asking: &Asking, record: &Fields) -> bool {
    let path = asking.ask.path();
    path.is_none_or(|path| record.get(path) == Some(&Value::Bool(true)))
}

impl Job {
    /// What is known is also what each of `all` says, one for each record.
    fn learn(&mut self, all: Vec<Value>) {
        for (record, says) in self.records.iter_mut().zip(all) {
            if let Value::Record(fields) = says {
                record.extend(fields);
            }
        }
    }

    /// Goes on with another turn of the loop that began last, for the records that have `again`
    /// true. Once there is none, goes on with the step at `end`, for all that the loop began with.
    fn turn(&mut self, again: &str, end: usize) {
        let Some(mut over) = self.over.pop() else {
            return;
        };
        let mut records = mem::take(&mut self.records).into_iter();
        for place in over.iter_mut().filter(|place| place.is_none()) {
            let Some(record) = records.next() else {
                break;
            };
            if record.get(again) == Some(&Value::Bool(true)) {
                self.records.push(record);
            } else {
                *place = Some(record);
            }
        }
        if self.records.is_empty() {
            self.records = over.into_iter().flatten().collect();
            self.next = end;
        } else {
            self.over.push(over);
        }
    }

    /// The records for `asking`, each with its place among all, if it is for any.
    fn rows(&self, asking: &Asking) -> Option<Value> {
        let rows = (0_i64..).zip(&self.records);
        let rows = rows.filter(|(_, record)| is_asked(asking, record));
        let rows = rows.map(|(place, record)| {
            let fields = asking.ask.reads().iter().map(|name| {
                let is_place = name == TRIGGERED_ROW;
                let value = is_place.then_some(Value::Int64(place));
                let value = value.or_else(|| record.get(name).cloned());
                (name.clone(), value.unwrap_or(Value::Null))
            });
            Value::Record(fields.collect())
        });
        let rows: Vec<_> = rows.collect();
        (!rows.is_empty()).then_some(Value::List(rows))
    }

    /// Knows what `asking` gave, which are these `rows`: the first of each record, and how many
    /// there were.
    fn hear(&mut self, asking: &Asking, rows: Vec<Vec<Value>>) {
        let mut found: BTreeMap<i64, (Vec<Value>, i64)> = BTreeMap::new();
        for row in rows {
            let mut values = row.into_iter();
            let Some(Value::Int64(place)) = values.next() else {
                continue;
            };
            let first = || (values.collect(), 0);
            let (_, count) = found.entry(place).or_insert_with(first);
            *count = count.saturating_add(1);
        }
        for (place, record) in (0_i64..).zip(&mut self.records) {
            if !is_asked(asking, record) {
                continue;
            }
            let (values, count) = found.remove(&place).unwrap_or_default();
            let values = values.into_iter().map(Some).chain(std::iter::repeat(None));
            let gives = asking.ask.gives().iter().zip(values);
            record.extend(gives.map(|(name, value)| (name.clone(), value.unwrap_or(Value::Null))));
            let counted = asking.ask.count();
            record.extend(counted.map(|name| (name.to_owned(), Value::Int64(count))));
        }
    }
}
