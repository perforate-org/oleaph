//! Statements that have the values of their parameters, and what is left to
//! send of their rows.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use leaph_gql_eval::postgres::SessionZone;
use leaph_sql::schema::Filling;
use leaph_sql::{Held, Motion, Passed, Verb};
use oleaph_doors::Load;
use oleaph_gql::{Answer, ResultColumn, numbered};
use oleaph_query::Value;

use super::copying::Copying;
use super::prepared::{Asked, Prepared};
use super::weight::{keep, of_answer, of_values};
use crate::frame::Formats;
use crate::kind::Kind;
use crate::refusal::Refusal;
use crate::reply::{Column, Replies};
use crate::value;

/// How many bytes a portal takes at least.
const LEAST: usize = 512;

/// A statement and the values of its parameters.
#[derive(Debug)]
pub(super) struct Portal {
    prepared: Arc<Prepared>,
    parameters: BTreeMap<String, Value>,
    results: Formats,
    /// What the client is told of its columns, once it is.
    columns: Option<Vec<Column>>,
    outcome: Option<Outcome>,
    life: Life,
    /// Counts its values and its rows.
    load: Load,
}

/// How long a portal is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Life {
    /// Until the transaction ends that it is bound in.
    Bound,
    /// It is a cursor, declared where there were so many savepoints.
    Declared(Held, usize),
    /// Until it is closed.
    Lasting,
}

/// What becomes of a transaction that portals are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Turned {
    /// It is over, and what it did is done.
    Done,
    /// It is over, and it did nothing.
    Lost,
    /// It went back to a savepoint, and there are so many now.
    Back(usize),
    /// It forgot savepoints, and there are so many now.
    Joined(usize),
}

/// Whether a statement gives rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rows {
    None,
    Some,
}

/// What a statement came to, and how much of it was sent.
#[derive(Debug)]
pub(super) struct Outcome {
    done: Done,
    answer: Answer,
    /// How many of its rows are behind: one more than there are where it was
    /// asked for those past the last.
    sent: usize,
}

/// What a client is told once a statement is done.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Done {
    /// This, and of how many rows.
    Data(Verb),
    /// This.
    Said(Cow<'static, str>),
}

impl Outcome {
    /// That of a statement which was to do `verb`.
    pub(super) const fn new(verb: Verb, answer: Answer) -> Self {
        Self {
            done: Done::Data(verb),
            answer,
            sent: 0,
        }
    }

    /// That of one about the connection: `said` says what was done.
    pub(super) fn said(said: impl Into<Cow<'static, str>>) -> Self {
        Self {
            done: Done::Said(said.into()),
            answer: Answer::default(),
            sent: 0,
        }
    }

    /// The setting `name`, which is `value`.
    pub(super) fn setting(name: &str, value: &str) -> Self {
        let row = vec![Value::Text(value.to_owned())];
        let answer = Answer::new(vec![ResultColumn::new(name.to_owned())], vec![row]);
        Self::told("SHOW", answer)
    }

    /// That of one which tells `answer` of something else, as `said`.
    pub(super) fn told(said: &'static str, answer: Answer) -> Self {
        Self {
            answer,
            ..Self::said(said)
        }
    }

    /// Goes as `motion` says, and tells of the rows on the way as `passed`
    /// says.
    fn fetch(&mut self, motion: Motion, passed: Passed) -> Self {
        let rows = self.answer.rows();
        let (places, to) = way(motion, self.sent, rows.len());
        self.sent = to;
        let count = places.len();
        match passed {
            Passed::Sent => {
                let rows = places.among(rows);
                Self {
                    answer: Answer::new(self.answer.columns().to_vec(), rows),
                    ..Self::said(format!("FETCH {count}"))
                }
            }
            Passed::Counted => Self::said(format!("MOVE {count}")),
        }
    }
}

/// The places of the rows, of which there are `count`, that are passed where
/// `behind` are behind and it is gone as `motion` says, in that order; and how
/// many are behind then.
fn way(motion: Motion, behind: usize, count: usize) -> (Way, usize) {
    let past = count.saturating_add(1);
    // The row it is at, or would be if there were more on both sides.
    let at = |further: i64| {
        let steps = usize::try_from(further.unsigned_abs()).unwrap_or(usize::MAX);
        if further.is_negative() {
            behind.saturating_sub(steps)
        } else {
            behind.saturating_add(steps).min(past)
        }
    };
    let single = |row: usize| {
        let place = row.checked_sub(1).filter(|place| *place < count);
        let places = place.map_or(0..0, |place| place..row);
        (Way::On(places), row)
    };
    match motion {
        Motion::Rows(0) => single(behind),
        Motion::By(further) => single(at(further)),
        Motion::To(row) => {
            let row = usize::try_from(row).unwrap_or_else(|_| {
                let from_last = usize::try_from(row.unsigned_abs()).unwrap_or(usize::MAX);
                past.saturating_sub(from_last)
            });
            single(row.min(past))
        }
        Motion::Rows(further) if further.is_negative() => back(at(further), behind),
        Motion::Beginning => back(0, behind),
        Motion::Rows(further) => on(behind, at(further), count),
        Motion::End => on(behind, past, count),
    }
}

/// On from where `behind` rows are behind, of `count`, to where `to` are.
fn on(behind: usize, to: usize, count: usize) -> (Way, usize) {
    let end = to.min(count);
    (Way::On(behind.min(end)..end), to)
}

/// Back from where `behind` rows are behind to where `to` are, the last of
/// which is passed too.
fn back(to: usize, behind: usize) -> (Way, usize) {
    let end = behind.saturating_sub(1);
    (Way::Back(to.saturating_sub(1).min(end)..end), to)
}

/// Places of rows, one after another.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Way {
    On(Range<usize>),
    Back(Range<usize>),
}

impl Way {
    /// How many there are.
    fn len(&self) -> usize {
        let (Self::On(places) | Self::Back(places)) = self;
        places.len()
    }

    /// Those of `rows` that are there, in the order they are passed.
    fn among<T: Clone>(self, rows: &[T]) -> Vec<T> {
        match self {
            Self::On(places) => rows.get(places).unwrap_or_default().to_vec(),
            Self::Back(places) => {
                let passed = rows.get(places).unwrap_or_default();
                passed.iter().rev().cloned().collect()
            }
        }
    }
}

impl Portal {
    /// `prepared` with the `values` of its parameters, whose rows are to be
    /// written in `results`, and which `load` counts.
    ///
    /// # Errors
    ///
    /// When there is no room for them.
    pub(super) fn new(
        prepared: Arc<Prepared>,
        values: Vec<Value>,
        (results, load): (Formats, Load),
    ) -> Result<Self, Refusal> {
        let mut portal = Self {
            prepared,
            parameters: numbered(values),
            results,
            columns: None,
            outcome: None,
            life: Life::Bound,
            load,
        };
        portal.count()?;
        Ok(portal)
    }

    /// The cursor over the rows that `query` came to, which is `held` so
    /// long, declared where there are so many savepoints, and which `load`
    /// counts.
    ///
    /// # Errors
    ///
    /// When there is no room for them.
    pub(super) fn declared(
        query: Arc<Prepared>,
        (answer, load): (Answer, Load),
        (held, saves): (Held, usize),
    ) -> Result<Self, Refusal> {
        let mut cursor = Self::new(query, Vec::new(), (Formats::TEXT, load))?;
        cursor.columns = Some(cursor.prepared.columns_of(kind_in(answer.rows())));
        cursor.outcome = Some(Outcome::new(Verb::Select, answer));
        cursor.life = Life::Declared(held, saves);
        cursor.count()?;
        Ok(cursor)
    }

    /// Counts what it takes in memory now.
    ///
    /// # Errors
    ///
    /// When there is no room for it: it is counted as it was before.
    pub(super) fn count(&mut self) -> Result<(), Refusal> {
        let values = of_values(self.parameters.values());
        let rows = self.outcome.as_ref();
        let rows = rows.map_or(0, |outcome| of_answer(&outcome.answer));
        let bytes = values.saturating_add(rows).saturating_add(LEAST);
        keep(&mut self.load, bytes, "the rows")
    }

    /// Whether it ran and is to have changed data.
    pub(super) fn is_change(&self) -> bool {
        let done = self.outcome.as_ref().map(|outcome| &outcome.done);
        matches!(done, Some(Done::Data(verb)) if *verb != Verb::Select)
    }

    /// What the client is told of its columns, once that is known.
    pub(super) fn columns(&self) -> Option<&[Column]> {
        self.columns.as_deref()
    }

    /// Goes over its rows as `motion` says, and tells of those on the way as
    /// `passed` says; `None` if it has not run.
    pub(super) fn fetch(&mut self, motion: Motion, passed: Passed) -> Option<Outcome> {
        let outcome = self.outcome.as_mut()?;
        Some(outcome.fetch(motion, passed))
    }

    /// Whether it is still there once its transaction `turned` so.
    pub(super) fn outlasts(&mut self, turned: Turned) -> bool {
        match (self.life, turned) {
            (Life::Lasting, _) | (Life::Bound, Turned::Back(_) | Turned::Joined(_)) => true,
            (Life::Declared(Held::Beyond, _), Turned::Done) => {
                self.life = Life::Lasting;
                true
            }
            (Life::Declared(_, saves), Turned::Back(left)) => saves < left,
            (Life::Declared(held, saves), Turned::Joined(left)) => {
                self.life = Life::Declared(held, saves.min(left));
                true
            }
            (Life::Bound | Life::Declared(..), Turned::Done | Turned::Lost) => false,
        }
    }

    /// The `COPY` that it is, if it is one.
    pub(super) fn copying(&self) -> Option<Arc<Copying>> {
        self.prepared.copying().map(Arc::clone)
    }

    /// The words that what goes wrong as it runs is found in, if they came with it.
    pub(super) fn words(&self) -> Option<&str> {
        self.prepared.words()
    }

    /// Whether it has to run before the types of its columns can be told.
    pub(super) fn is_vague(&self) -> bool {
        self.prepared.is_vague()
    }

    /// Runs it by `run`, unless it ran or there is nothing to run: whether
    /// there is room for what it came to, as [`Portal::count`] says.
    ///
    /// # Errors
    ///
    /// Those of `run`.
    pub(super) async fn run(
        &mut self,
        run: impl AsyncFnOnce(Asked<'_>) -> Result<Outcome, Refusal>,
    ) -> Result<Result<(), Refusal>, Refusal> {
        if self.outcome.is_none()
            && let Some(asked) = self.prepared.asked(&self.parameters)
        {
            self.outcome = Some(run(asked).await?);
            return Ok(self.count());
        }
        Ok(Ok(()))
    }

    /// Tells `replies` what its rows are, or that there are none.
    pub(super) fn describe(&mut self, replies: &mut Replies) {
        if self.announce(replies) == Rows::None {
            replies.no_columns();
        }
    }

    /// Tells `replies` what its rows are, if there are to be any. A column
    /// is of the type that is known of it, or else of that of the values
    /// which it has, once it ran.
    pub(super) fn announce(&mut self, replies: &mut Replies) -> Rows {
        let rows = self.outcome.as_ref().map(|outcome| outcome.answer.rows());
        let rows = rows.unwrap_or_default();
        // Of one whose rows were let go the client was told before.
        let told = self.columns.take().filter(|_| rows.is_empty());
        let columns = told.unwrap_or_else(|| self.prepared.columns_of(kind_in(rows)));
        let announced = if columns.is_empty() {
            Rows::None
        } else {
            replies.columns(&columns, |place| self.results.at(place));
            Rows::Some
        };
        self.columns = Some(columns);
        announced
    }

    /// Sends `replies` the next rows of what it came to, `limit` at most
    /// unless that is zero, to a session that goes by `zone`, and that it is
    /// done if those are all. One that came to nothing is of an empty text.
    ///
    /// # Errors
    ///
    /// When a value is none of the type that its column was said to be of.
    pub(super) async fn send(
        &mut self,
        limit: usize,
        zone: Option<&SessionZone>,
        replies: &mut Replies,
    ) -> Result<(), Refusal> {
        let Some(outcome) = &mut self.outcome else {
            replies.empty();
            return Ok(());
        };
        // A client that did not ask has to know them already, as those of
        // the statement.
        let columns = self.columns.get_or_insert_with(|| self.prepared.columns());
        let answered = outcome.answer.columns();
        let rows = outcome.answer.rows();
        let rows = rows.get(outcome.sent..).unwrap_or_default();
        let count = if limit == 0 {
            rows.len()
        } else {
            limit.min(rows.len())
        };
        for row in rows.iter().take(count) {
            replies.row(columns.len(), |place, out| {
                let given = row.get(place).unwrap_or(&Value::Null);
                let kind = columns.get(place).map_or(Kind::TEXT, |column| column.kind);
                let scale = answered.get(place).map_or(0, ResultColumn::scale);
                value::write(kind, self.results.at(place), (given, scale), zone, out)
            })?;
            replies.flow().await;
        }
        outcome.sent = outcome.sent.saturating_add(count);
        if count < rows.len() {
            replies.suspended();
            return Ok(());
        }
        let count = if columns.is_empty() {
            outcome.answer.count()
        } else {
            count
        };
        replies.done(&match &outcome.done {
            Done::Said(said) => said.clone().into_owned(),
            Done::Data(Verb::Insert) => format!("INSERT 0 {count}"),
            Done::Data(verb @ (Verb::Select | Verb::Update | Verb::Delete | Verb::Merge)) => {
                format!("{verb} {count}")
            }
            Done::Data(
                Verb::CreateTableAs(Filling::Queried)
                | Verb::CreateMaterializedView(Filling::Queried),
            ) if outcome.answer.remarks().is_empty() => format!("SELECT {count}"),
            Done::Data(verb) => verb.to_string(),
        });
        if self.life == Life::Bound {
            // Nobody asks for them again.
            outcome.answer.forget();
            self.count()?;
        }
        Ok(())
    }
}

/// Of what kind the values at a place are in `rows`.
fn kind_in(rows: &[Vec<Value>]) -> impl Fn(usize) -> Kind {
    |place| Kind::of_values(rows.iter().filter_map(|row| row.get(place)))
}
