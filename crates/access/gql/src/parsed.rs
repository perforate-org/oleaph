//! A query as its text says it, before its names mean anything.

pub(crate) mod defining;
pub(crate) mod explaining;
pub(crate) mod indexing;
mod kept;
pub(crate) mod permitting;
pub(crate) mod prepared;
mod said;
pub(crate) mod shape;
mod tables;
pub(crate) mod text;
pub(crate) mod views;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::iter;
use std::sync::Arc;
use std::time::Duration;

use leaph_gql::ast::{
    MergeBy, ResultStatement, SimpleQueryStatement, Statement, StatementBlock,
    TransactionAccessMode, TransactionActivity, TransactionEnd,
};
use leaph_gql::{GqlError, Value, lexer, parser, validate};
use leaph_gql_planner::{PhysicalPlan, PlannerError, build_block_plan, restated};
use leaph_sql::{Effect, Lock, Recall, Set, Source, SqlError, Verb};
use oleaph_shares::{Full, Lease, Room};

use self::defining::Defining;
use self::explaining::Explaining;
use self::indexing::IndexChange;
use self::kept::Kept;
use self::permitting::Permitting;
use self::prepared::Prepared;
use self::prepared::handed::Handed;
use self::prepared::plans::Plans;
use self::prepared::returned::Scales;
use self::shape::Shape;
use self::text::{Language, Text, cypher};
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::system::{Lore, Untold, names};
use crate::plan::SystemQuery;
use crate::plan::column::ResultColumn;
use crate::plan::given::{Given, NOW, time};
use crate::plan::lower::{self, Ending, Lowered, Purpose, Refused, Speech};

/// All that `why` says, for one who is shown no more than a text: where SQL stops being that, and
/// what may help.
fn in_full(why: &SqlError) -> String {
    let at = why.at().filter(|_| matches!(why, SqlError::Syntax { .. }));
    let at = at.map_or_else(String::new, |at| format!(" (at {at})"));
    let more = why
        .more()
        .map_or_else(String::new, |more| format!(". {more}"));
    format!("{why}{at}{more}")
}

/// Why a text cannot be asked. Nothing was read for it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unfit {
    /// It is no GQL.
    #[error(transparent)]
    Invalid(#[from] GqlError),
    /// It is no SQL, or SQL that means nothing over the tables there are.
    #[error("{}", in_full(.0))]
    Sql(#[from] SqlError),
    /// It leaves something else that is kept with what means nothing.
    #[error(transparent)]
    Spoiling(SqlError),
    /// There is no plan for it.
    #[error(transparent)]
    Unplanned(#[from] PlannerError),
    /// It is more than a query, or asks for what is not supported yet.
    #[error(transparent)]
    Refused(#[from] Refused),
    /// It is no query: it makes or drops indexes. That is no part of a
    /// transaction, and nothing for one who may only read.
    #[error("a text that makes or drops an index goes by itself, from one who may write")]
    Indexing(Vec<IndexChange>),
    /// It is no query: it declares a table, changes one or drops it, as an
    /// [index](Self::Indexing) is made or dropped.
    #[error("a text that changes a table goes by itself, from one who may write")]
    Defining(Defining),
    /// It reads no graph, but what the system tells of the tables that there
    /// are. That is no part of a transaction, nor of several queries at once.
    #[error("a text that asks the system goes by itself")]
    System(SystemQuery),
    /// It calls a function of the system beside what it reads, and that says nothing.
    #[error(transparent)]
    Untold(#[from] Untold),
    /// It is no query: it says who sees what of the graph from now on, which
    /// is for one who may write to say, as of an [index](Self::Indexing).
    #[error("a text that grants or revokes goes by itself, from one who may write")]
    Granting(Permitting),
    /// It is no query of its own: it asks what someone else sees, which is for one
    /// who may write to ask, as [who sees what](Self::Granting) is to say.
    #[error("a text that explains access goes by itself, from one who may write")]
    Explaining(Explaining),
    /// To read it takes more than there is memory for.
    #[error("the query takes more memory than there is for it")]
    Crowded,
}

impl From<Full> for Unfit {
    fn from(_: Full) -> Self {
        Self::Crowded
    }
}

/// How many calls of functions of the system may be within one another.
const DEEPEST: usize = 32;

/// What is refused where a transaction is declared `READ ONLY`.
const READ_ONLY: &str = "a change in a READ ONLY transaction";

/// The queries that were asked last.
static KEPT: Kept<Text, Parsed> = Kept::new();

/// A query that parsed, whose names may mean anything yet.
#[derive(Debug, Clone)]
pub struct Parsed {
    read: Arc<Read>,
    #[expect(dead_code, reason = "it counts for as long as it is there")]
    lease: Option<Arc<Lease>>,
}

/// A text and what it comes to.
#[derive(Debug)]
struct Read {
    text: Text,
    body: Body,
    /// Its plans.
    prepared: Plans<Prepared>,
}

/// What a query is, by its language.
#[derive(Debug)]
enum Body {
    /// GQL, which is planned without knowing the names, and how it ends.
    Planned(Box<Planned>),
    /// GQL that says what comes of what is there already by a unique property,
    /// or what a trigger does, and how it ends. Which properties are unique is for
    /// a catalog to say, and only then is there a plan. It may change the graph.
    Keyed(Box<Keyed>),
    /// SQL. Whether a table's rows are vertices or edges is for a catalog
    /// to say, and only then is there a plan.
    Sql(Box<Sql>),
}

/// What the planner of GQL is told of the tables that there are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Knowing {
    /// What is unique.
    Keys,
    /// All that it is told for SQL: that is what the query was made of.
    Tables,
}

/// GQL that has a plan by what is declared.
#[derive(Debug)]
struct Keyed {
    speech: Speech,
    knowing: Knowing,
    block: StatementBlock,
    ending: Ending,
    plans: Plans<PhysicalPlan>,
}

/// SQL that has a plan by the tables that there are.
#[derive(Debug)]
struct Sql {
    parsed: leaph_sql::Parsed,
    plans: Plans<tables::Planned>,
}

impl Keyed {
    /// Its plan by the names in `catalog`.
    fn planned(&self, catalog: &Catalog) -> Result<Arc<PhysicalPlan>, PlannerError> {
        self.plans.by(catalog, || {
            tables::keyed((&self.block, self.knowing), catalog)
        })
    }
}

impl Sql {
    /// Its plan by the names in `catalog`, where it is what `text` says.
    fn planned(&self, text: &Text, catalog: &Catalog) -> Result<Arc<tables::Planned>, Unfit> {
        self.plans.by(catalog, || {
            let opened = views::opened(text, &self.parsed, catalog)?;
            let parsed = opened.as_ref().unwrap_or(&self.parsed);
            is_changed_by_hand(parsed, catalog)?;
            tables::plan(parsed, catalog)
        })
    }

    /// What it takes and gives, as [`Self::planned`].
    fn shape(&self, text: &Text, catalog: &Catalog) -> Result<Shape, SqlError> {
        let opened = views::opened(text, &self.parsed, catalog)?;
        let parsed = opened.as_ref().unwrap_or(&self.parsed);
        let shape = tables::shape(parsed, catalog)?;
        let asks = views::asks(text, &self.parsed, catalog);
        let mut shape = Shape::new(shape, catalog, asks);
        if !views::has_views(text, &self.parsed, catalog) {
            shape.computed = tables::computed(parsed, catalog);
        }
        Ok(shape)
    }
}

/// GQL that has a plan.
#[derive(Debug)]
struct Planned {
    /// What it says, which its plan no longer has the types of.
    block: StatementBlock,
    speech: Speech,
    plan: PhysicalPlan,
    ending: Ending,
}

impl Parsed {
    /// The query that `text` is.
    ///
    /// # Errors
    ///
    /// [`Unfit`].
    pub fn of(text: &Text) -> Result<Self, Unfit> {
        KEPT.by(text, || Self::new(text))
    }

    /// The same, which takes of `room` what it [weighs](Text::weight) for as long as any
    /// clone of it is there, unless it was asked for lately: those that are kept for
    /// whoever asks for them next have a bound of their own.
    ///
    /// # Errors
    ///
    /// [`Unfit`], and [`Unfit::Crowded`] before any of it is read.
    pub fn in_room(text: &Text, room: &Room) -> Result<Self, Unfit> {
        let mut lease = None;
        let parsed = KEPT.by(text, || {
            lease = Some(Arc::new(room.take(text.weight())?));
            Self::new(text)
        })?;
        Ok(Self { lease, ..parsed })
    }

    fn new(text: &Text) -> Result<Self, Unfit> {
        Ok(Self {
            read: Arc::new(Read::of(text.clone())?),
            lease: None,
        })
    }

    /// The query that `text`, which is GQL, is.
    ///
    /// # Errors
    ///
    /// [`Unfit`].
    pub fn gql(text: &str) -> Result<Self, Unfit> {
        Self::of(&Text::gql(text))
    }

    /// The query that `text`, which is SQL, is.
    ///
    /// # Errors
    ///
    /// [`Unfit`]. What it says of a table or a column that is not there
    /// comes later, by a catalog.
    pub fn sql(text: &str) -> Result<Self, Unfit> {
        Self::of(&Text::sql(text))
    }

    /// The text.
    #[must_use]
    pub fn text(&self) -> &Text {
        &self.read.text
    }

    /// Whether it changes the graph, so that it is an [`Edit`](crate::Edit)
    /// and no [`Query`](crate::Query).
    #[must_use]
    pub fn is_edit(&self) -> bool {
        self.read.body.is_edit()
    }

    /// What kind of statement it is, in SQL.
    #[must_use]
    pub fn verb(&self) -> Option<Verb> {
        match &self.read.body {
            Body::Planned(..) | Body::Keyed(..) => None,
            Body::Sql(sql) => Some(sql.parsed.verb()),
        }
    }

    /// What it sets of the connection that it comes by, by `set_config`: for
    /// whoever holds that to see to, once it is answered.
    #[must_use]
    pub fn sets(&self) -> &[Set] {
        match &self.read.body {
            Body::Planned(..) | Body::Keyed(..) => &[],
            Body::Sql(sql) => sql.parsed.sets(),
        }
    }

    /// What it does, by `pg_advisory_lock` and its like, with the locks that
    /// whoever asks holds: for that to see to before it asks.
    #[must_use]
    pub fn locks(&self) -> &[Lock] {
        match &self.read.body {
            Body::Planned(..) | Body::Keyed(..) => &[],
            Body::Sql(sql) => sql.parsed.locks(),
        }
    }

    /// The numbers that it asks for, by `currval` and its like, of those that
    /// sequences gave to whoever asks: for that to give with its parameters.
    #[must_use]
    pub fn recalls(&self) -> &[Recall] {
        match &self.read.body {
            Body::Planned(..) | Body::Keyed(..) => &[],
            Body::Sql(sql) => sql.parsed.recalls(),
        }
    }

    /// Whether it may ask what time it is, also by the default of a column or by
    /// a view.
    fn may_ask_the_time(&self) -> bool {
        let may_be_view = match &self.read.body {
            Body::Planned(..) | Body::Keyed(..) => false,
            Body::Sql(sql) => {
                let mentions = sql.parsed.mentions();
                mentions.tables().next().is_some() || mentions.routines().next().is_some()
            }
        };
        self.is_edit() || may_be_view || said::asks_the_time(self.read.text.as_str())
    }

    /// The tables and the views that it names, if it is SQL, and the enumerated
    /// types, and what it calls functions by.
    pub(crate) fn mentioned(&self) -> [BTreeSet<Name>; 3] {
        match &self.read.body {
            Body::Planned(..) | Body::Keyed(..) => Default::default(),
            Body::Sql(sql) => {
                let path = self.read.text.path();
                [
                    views::sources(&sql.parsed, path),
                    views::types(&sql.parsed, path),
                    views::called(&sql.parsed, path),
                ]
            }
        }
    }

    /// `parameters`, and [what time it is](crate::NOW) if it may ask, also by
    /// the default of a column: `now` says that, since the Unix epoch.
    #[must_use]
    pub fn timed<'a>(
        &self,
        parameters: &'a BTreeMap<String, Value>,
        now: impl FnOnce() -> Duration,
    ) -> Cow<'a, BTreeMap<String, Value>> {
        if self.may_ask_the_time() {
            told_the_time(parameters, now)
        } else {
            Cow::Borrowed(parameters)
        }
    }

    /// The same where the views are those of `catalog`: one that reads tables
    /// alone, or views that do not ask, is told no time.
    #[must_use]
    pub fn timed_by<'a>(
        &self,
        catalog: &Catalog,
        parameters: &'a BTreeMap<String, Value>,
        now: impl FnOnce() -> Duration,
    ) -> Cow<'a, BTreeMap<String, Value>> {
        let by_view = match &self.read.body {
            Body::Planned(..) | Body::Keyed(..) => false,
            Body::Sql(sql) => views::ask_the_time(&self.read.text, &sql.parsed, catalog),
        };
        if self.is_edit() || by_view || said::asks_the_time(self.read.text.as_str()) {
            told_the_time(parameters, now)
        } else {
            Cow::Borrowed(parameters)
        }
    }

    /// Its plan by the names in `catalog`, if it asks the system beside what that
    /// declares: none for one that only asks the system.
    fn beside(&self, catalog: &Catalog) -> Option<Arc<tables::Planned>> {
        let Body::Sql(sql) = &self.read.body else {
            return None;
        };
        // One without a plan is told why where it is asked.
        let planned = sql.planned(&self.read.text, catalog).ok()?;
        matches!(planned.source, Source::Both(_)).then_some(planned)
    }

    /// Whether it asks the system beside what `catalog` declares.
    #[must_use]
    pub fn asks_beside(&self, catalog: &Catalog) -> bool {
        self.beside(catalog).is_some()
    }

    /// `parameters`, and what it [asks the system beside](Self::asks_beside) what
    /// `catalog` declares, as the lore that `who` is asked for has it: the rows of
    /// the tables, and what the functions say.
    ///
    /// # Errors
    ///
    /// [`Unfit`], where a function says nothing.
    pub fn given<'a, L: Lore>(
        &self,
        catalog: &Catalog,
        parameters: &'a BTreeMap<String, Value>,
        who: impl FnOnce() -> L,
    ) -> Result<Cow<'a, BTreeMap<String, Value>>, Unfit> {
        let beside = self.beside(catalog);
        let Some((planned, Source::Both(tables))) = beside.as_ref().map(|by| (by, &by.source))
        else {
            return Ok(Cow::Borrowed(parameters));
        };
        let lore = who();
        let rows = tables.iter();
        let rows = rows.map(|table| (table.parameter(), lore.rows(table).into_value()));
        let mut given = parameters.clone();
        given.extend(rows);
        let purpose = if self.is_edit() {
            Purpose::Change(self.ending())
        } else {
            Purpose::Read(self.ending())
        };
        // A call within another is found once that has its answer.
        for _ in 0..DEEPEST {
            let calls = lower::calls(&planned.plan, purpose, catalog, &given)?;
            if calls.is_empty() {
                break;
            }
            for call in calls {
                let (function, arguments) = call.parts();
                let value = lore.tell(function, arguments)?;
                call.say(value, &mut given);
            }
        }
        Ok(Cow::Owned(given))
    }

    /// What it takes and gives, by what `catalog` declares: nothing is known
    /// of a query in GQL.
    ///
    /// # Errors
    ///
    /// [`Unfit`], for SQL that means nothing over the tables there are.
    pub fn shape(&self, catalog: &Catalog) -> Result<Shape, Unfit> {
        match &self.read.body {
            Body::Planned(..) | Body::Keyed(..) => Ok(Shape::default()),
            Body::Sql(sql) => Ok(sql.shape(&self.read.text, catalog)?),
        }
    }

    /// How it ends.
    pub(crate) fn ending(&self) -> Ending {
        match &self.read.body {
            Body::Planned(gql) => gql.ending,
            Body::Keyed(gql) => gql.ending,
            Body::Sql(sql) if sql.parsed.returns() => Ending::Result,
            Body::Sql(_) if self.read.text.language() == Language::Counted => Ending::Counted,
            Body::Sql(_) => Ending::Silent,
        }
    }

    /// It, which only reads, planned by the names in `catalog` for `parameters`.
    pub(crate) fn prepared(
        &self,
        catalog: &Catalog,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Arc<Prepared>, Unfit> {
        self.prepared_for(Purpose::Read(self.ending()), catalog, parameters)
    }

    /// It, planned for `purpose` by the names in `catalog` for `parameters`.
    pub(crate) fn prepared_for(
        &self,
        purpose: Purpose,
        catalog: &Catalog,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<Arc<Prepared>, Unfit> {
        let fits = |plan: &Prepared| plan.fits(purpose, parameters);
        if let Some(prepared) = self.read.prepared.find(catalog, fits) {
            return Ok(prepared);
        }
        let answered = self.answered(purpose, catalog, parameters)?;
        // What a statement in SQL means is for the tables to say too.
        let Lowered {
            known, sequences, ..
        } = &answered.0;
        let names = match self.read.text.language() {
            Language::Gql if sequences.is_empty() => catalog.only_read(known),
            Language::Gql | Language::Sql | Language::Counted => {
                catalog.only_tables(known, sequences, self.mentioned())
            }
        };
        let prepared = Arc::new(Prepared::new(
            (purpose, answered),
            Handed::new(names),
            parameters,
        ));
        if prepared.lasts() {
            self.read.prepared.keep(catalog, &prepared);
        }
        Ok(prepared)
    }

    /// Its plan for `purpose` by the names in `catalog`, its parameters `$name` the values
    /// of `parameters`, and the columns of the answer: those of the plan, in their order.
    pub(crate) fn answered(
        &self,
        purpose: Purpose,
        catalog: &Catalog,
        parameters: &BTreeMap<String, Value>,
    ) -> Result<(Lowered, Vec<ResultColumn>), Unfit> {
        Ok(match &self.read.body {
            Body::Planned(gql) => {
                let lowered = lower::lower(&gql.plan, (purpose, gql.speech), catalog, parameters)?;
                let scales = Scales::of(&gql.block, catalog, parameters);
                let columns = scales.columns(&lowered.plan);
                (lowered, columns)
            }
            Body::Keyed(gql) => {
                let plan = gql.planned(catalog)?;
                let mut lowered = lower::lower(&plan, (purpose, gql.speech), catalog, parameters)?;
                if gql.knowing == Knowing::Tables {
                    lowered.plan = lowered.plan.enlisting();
                }
                let scales = Scales::of(&gql.block, catalog, parameters);
                let columns = scales.columns(&lowered.plan);
                (lowered, columns)
            }
            Body::Sql(sql) => {
                let sql = sql.planned(&self.read.text, catalog)?;
                let lowered = listed(&sql, purpose, catalog, parameters)?;
                let scales = Scales::of(&sql.block, catalog, parameters);
                let columns = scales.columns(&lowered.plan).into_iter();
                let columns = columns.zip(sql.columns.iter().cloned());
                let columns = columns.map(|(column, name)| column.called(name)).collect();
                (lowered, columns)
            }
        })
    }
}

impl Read {
    /// What `text` comes to.
    fn of(text: Text) -> Result<Self, Unfit> {
        let body = match text.language() {
            Language::Gql => Body::gql(text.as_str())?,
            Language::Sql => Body::sql(&text)?,
            Language::Counted => Body::sql(&text)?.by_row(),
        };
        Ok(Self {
            text,
            body,
            prepared: Plans::default(),
        })
    }
}

impl Body {
    /// It, where a change in SQL ends in a row for each that it changed.
    fn by_row(self) -> Self {
        match self {
            Self::Sql(sql) => Self::over_tables(sql.parsed.by_row()),
            body @ (Self::Planned(..) | Self::Keyed(..)) => body,
        }
    }

    /// `text`, which is SQL.
    fn sql(text: &Text) -> Result<Self, Unfit> {
        let parsed = views::read(text)?;
        let effect = parsed.effect();
        if effect == Effect::Defines {
            Err(Unfit::Defining(Defining::new(text, Box::new(parsed))))
        } else if effect == Effect::Grants {
            Err(Unfit::Granting(Permitting::sql(text, Box::new(parsed))))
        } else {
            Ok(Self::over_tables(parsed))
        }
    }

    /// `parsed`, which has no plan yet.
    fn over_tables(parsed: leaph_sql::Parsed) -> Self {
        Self::Sql(Box::new(Sql {
            parsed,
            plans: Plans::default(),
        }))
    }

    /// `text`, which is GQL.
    fn gql(text: &str) -> Result<Self, Unfit> {
        let (speech, language, program) = cypher::program(text).map_or_else(
            || (Speech::Gql, lexer::Language::Gql, parser::parse(text)),
            |program| (Speech::Cypher, lexer::Language::Cypher, program),
        );
        let program = program.map_err(|error| {
            let changes = indexing::changes(text).map(|changes| changes.map(Unfit::Indexing));
            let other = changes.or_else(|| {
                let explaining = explaining::explaining(text);
                explaining.map(|explaining| explaining.map(Unfit::Explaining))
            });
            other.map_or_else(|| error.into(), |unfit| unfit.unwrap_or_else(|unfit| unfit))
        })?;
        validate::validate(&program)?;
        let refuse = |what: &str| Refused::Unsupported(what.to_owned());
        if !program.session_activity.is_empty() {
            return Err(refuse("a change of the session").into());
        }
        let mut is_read_only = false;
        let body = match program.transaction_activity {
            Some(TransactionActivity {
                start: Some(start),
                body,
                end: Some(TransactionEnd::Commit),
                ..
            }) => {
                is_read_only = start
                    .access_modes
                    .contains(&TransactionAccessMode::ReadOnly);
                body
            }
            Some(activity) if activity.start.is_some() || activity.end.is_some() => {
                return Err(refuse("a transaction of several requests").into());
            }
            Some(activity) => activity.body,
            None => None,
        };
        let block = body.ok_or_else(|| refuse("an empty query"))?;
        let block = restated(&block, language);
        if is_set_after_next(&block) {
            return Err(refuse("a set operation after NEXT").into());
        }
        let granting = permitting::granting::granting(&block).transpose()?;
        if is_read_only && granting.is_some() {
            return Err(refuse(READ_ONLY).into());
        }
        if let Some(granting) = granting {
            return Err(Unfit::Granting(Permitting::gql(granting)));
        }
        let ending = ending(&block);
        let planned = if is_keyed(&block) {
            Self::Keyed(Box::new(Keyed {
                speech,
                knowing: Knowing::Keys,
                block,
                ending,
                plans: Plans::default(),
            }))
        } else {
            Self::Planned(Box::new(Planned {
                speech,
                ending,
                plan: build_block_plan(&block, None)?,
                block,
            }))
        };
        if is_read_only && planned.is_edit() {
            return Err(refuse(READ_ONLY).into());
        }
        Ok(planned)
    }

    /// Whether it changes the graph.
    fn is_edit(&self) -> bool {
        match self {
            Self::Planned(gql) => gql.plan.has_dml() || gql.plan.ops().iter().any(lower::changes),
            Self::Keyed(..) => true,
            Self::Sql(sql) => sql.parsed.effect() == Effect::Writes,
        }
    }
}

/// How `block` ends.
fn ending(block: &StatementBlock) -> Ending {
    let last = block.next.last();
    let last = last.map_or(&block.first, |next| &next.statement);
    let returns = |result: &ResultStatement| !matches!(result, ResultStatement::Finish);
    let is_returned = matches!(last, Statement::Query(query)
        if query.left.result.as_ref().is_some_and(returns));
    if is_returned {
        Ending::Result
    } else {
        Ending::Silent
    }
}

/// Whether any statement of `block` is an `INSERT … ON CONFLICT`. One within a
/// `CALL` is for nobody: nothing changes the graph there.
fn is_keyed(block: &StatementBlock) -> bool {
    let next = block.next.iter().map(|next| &next.statement);
    let mut parts = iter::once(&block.first).chain(next).flat_map(|statement| {
        if let Statement::Query(query) = statement {
            query.left.parts.as_slice()
        } else {
            &[]
        }
    });
    parts.any(|part| {
        let mut part = part;
        while let SimpleQueryStatement::Focused {
            body: Some(body), ..
        } = part
        {
            part = body;
        }
        matches!(part, SimpleQueryStatement::Merge(merge)
            if matches!(merge.by, MergeBy::Conflict(_)))
    })
}

/// Whether `block` puts results together after a `NEXT`: the planner does
/// not say which rows the second of them begins with.
fn is_set_after_next(block: &StatementBlock) -> bool {
    block
        .next
        .iter()
        .any(|next| matches!(&next.statement, Statement::Query(query) if !query.rest.is_empty()))
}

/// Nothing, unless `parsed` changes rows of `catalog` that a query alone says, if any.
fn is_changed_by_hand(parsed: &leaph_sql::Parsed, catalog: &Catalog) -> Result<(), Refused> {
    let tables = parsed.aims().names().filter_map(|name| {
        let rows = catalog.rows_called(&Name::new(name).ok()?)?;
        Some((rows, catalog.table(rows)?))
    });
    let mut kept = tables.filter(|(_, table)| table.openness().is_of_query());
    kept.next()
        .map_or(Ok(()), |(rows, _)| Err(Refused::Kept(catalog.called(rows))))
}

/// The plan of `sql` as [`lower::lower`] has it, which is to list what it
/// finds, unless it reads the tables of the system.
fn listed(
    sql: &tables::Planned,
    purpose: Purpose,
    catalog: &Catalog,
    parameters: &BTreeMap<String, Value>,
) -> Result<Lowered, Unfit> {
    let (lowering, catalog) = match &sql.source {
        Source::Own | Source::Both(_) => ((purpose, Speech::Sql), Cow::Borrowed(catalog)),
        // A statement may ask for the schemas in which it looks for names.
        Source::System => {
            let names = names().with_schemas_of(catalog);
            let lowering = (Purpose::Read(Ending::Result), Speech::System);
            (lowering, Cow::Owned(names))
        }
    };
    let mut lowered = lower::lower(&sql.plan, lowering, &catalog, parameters)?;
    lowered.plan = lowered.plan.enlisting();
    match &sql.source {
        Source::Own | Source::Both(_) => Ok(lowered),
        Source::System => {
            let columns = sql.columns.iter().cloned();
            let columns = columns.map(ResultColumn::new).collect();
            let given = Given::new(parameters.clone());
            Err(Unfit::System(SystemQuery::new(
                lowered.plan,
                columns,
                given,
            )))
        }
    }
}

/// `parameters`, and what time it is, which `now` says.
fn told_the_time(
    parameters: &BTreeMap<String, Value>,
    now: impl FnOnce() -> Duration,
) -> Cow<'_, BTreeMap<String, Value>> {
    let mut timed = parameters.clone();
    let _own = timed.insert(NOW.to_owned(), time(now()));
    Cow::Owned(timed)
}

#[cfg(test)]
mod tests {
    use oleaph_shares::Room;

    use super::text::Text;
    use super::{Parsed, Unfit};

    #[test]
    fn what_a_text_says_takes_memory_for_as_long_as_it_is_there() {
        let text = Text::sql(format!("SELECT {}", vec!["17"; 500].join(", ")));
        let weight = text.weight();
        let little = Room::for_most(weight >> 1);
        let refused = Parsed::in_room(&text, &little);
        assert!(matches!(refused, Err(Unfit::Crowded)), "{refused:?}");
        assert_eq!(little.taken(), 0);

        let room = Room::for_most(weight);
        let parsed = Parsed::in_room(&text, &room).unwrap();
        assert!(room.taken() > weight >> 1);
        let other = parsed.clone();
        drop(parsed);
        assert!(room.taken() > weight >> 1, "a clone is there");
        drop(other);
        assert_eq!(room.taken(), 0);

        // It is kept since, which has a bound of its own.
        let _parsed = Parsed::in_room(&text, &little).unwrap();
        assert_eq!(little.taken(), 0);
    }
}
