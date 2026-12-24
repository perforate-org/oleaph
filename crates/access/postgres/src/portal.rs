//! Statements that have the values of their parameters, and what is left to
//! send of their rows.

use std::collections::BTreeMap;
use std::sync::Arc;

use leaph_sql::Verb;
use oleaph_gql::{Answer, numbered};
use oleaph_query::Value;

use crate::frame::Formats;
use crate::kind::Kind;
use crate::prepared::Prepared;
use crate::refusal::Refusal;
use crate::reply::{Column, Replies};

/// A statement and the values of its parameters.
#[derive(Debug)]
pub(crate) struct Portal {
    prepared: Arc<Prepared>,
    parameters: BTreeMap<String, Value>,
    results: Formats,
    /// What the client is told of its columns, once it is.
    columns: Option<Vec<Column>>,
    outcome: Option<Outcome>,
}

/// Whether a statement gives rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rows {
    None,
    Some,
}

/// What a statement came to, and how much of it was sent.
#[derive(Debug)]
pub(crate) struct Outcome {
    done: Done,
    answer: Answer,
    sent: usize,
}

/// What a client is told once a statement is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Done {
    /// This, and of how many rows.
    Data(Verb),
    /// This.
    Said(&'static str),
}

impl Outcome {
    /// That of a statement which was to do `verb`.
    pub(crate) const fn new(verb: Verb, answer: Answer) -> Self {
        Self {
            done: Done::Data(verb),
            answer,
            sent: 0,
        }
    }

    /// That of one about the connection: `said` says what was done.
    pub(crate) fn said(said: &'static str) -> Self {
        Self {
            done: Done::Said(said),
            answer: Answer::default(),
            sent: 0,
        }
    }

    /// The setting `name`, which is `value`.
    pub(crate) fn setting(name: &str, value: &str) -> Self {
        let row = vec![Value::Text(value.to_owned())];
        Self {
            answer: Answer::new(vec![name.to_owned()], vec![row]),
            ..Self::said("SHOW")
        }
    }
}

impl Portal {
    /// `prepared` with the `values` of its parameters, whose rows are to be
    /// written in `results`.
    pub(crate) fn new(prepared: Arc<Prepared>, values: Vec<Value>, results: Formats) -> Self {
        Self {
            prepared,
            parameters: numbered(values),
            results,
            columns: None,
            outcome: None,
        }
    }

    /// The statement.
    pub(crate) fn prepared(&self) -> &Prepared {
        &self.prepared
    }

    /// The values of its parameters, by their names.
    pub(crate) const fn parameters(&self) -> &BTreeMap<String, Value> {
        &self.parameters
    }

    /// Whether it ran.
    pub(crate) const fn is_run(&self) -> bool {
        self.outcome.is_some()
    }

    /// It ran, and this is what it came to.
    pub(crate) fn ran(&mut self, outcome: Outcome) {
        self.outcome = Some(outcome);
    }

    /// Tells `replies` what its rows are, or that there are none.
    pub(crate) fn describe(&mut self, replies: &mut Replies) {
        if self.announce(replies) == Rows::None {
            replies.no_columns();
        }
    }

    /// Tells `replies` what its rows are, if there are to be any. A column
    /// is of the type that is known of it, or else of that of the values
    /// which it has, once it ran.
    pub(crate) fn announce(&mut self, replies: &mut Replies) -> Rows {
        let rows = self.outcome.as_ref().map(|outcome| outcome.answer.rows());
        let rows = rows.unwrap_or_default();
        let kind = |place| Kind::of_values(rows.iter().filter_map(|row| row.get(place)));
        let columns = self.prepared.columns_of(kind);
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
    /// unless that is zero, and that it is done if those are all. One that
    /// came to nothing is of an empty text.
    ///
    /// # Errors
    ///
    /// When a value is none of the type that its column was said to be of.
    pub(crate) fn send(&mut self, limit: usize, replies: &mut Replies) -> Result<(), Refusal> {
        let Some(outcome) = &mut self.outcome else {
            replies.empty();
            return Ok(());
        };
        // A client that did not ask has to know them already, as those of
        // the statement.
        let columns = self.columns.get_or_insert_with(|| self.prepared.columns());
        let rows = outcome.answer.rows();
        let rows = rows.get(outcome.sent..).unwrap_or_default();
        let count = if limit == 0 {
            rows.len()
        } else {
            limit.min(rows.len())
        };
        for row in rows.iter().take(count) {
            replies.row(columns.len(), |place, out| {
                let value = row.get(place).unwrap_or(&Value::Null);
                let kind = columns.get(place).map_or(Kind::TEXT, |column| column.kind);
                kind.write(self.results.at(place), value, out)
            })?;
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
        replies.done(&match outcome.done {
            Done::Said(said) => said.to_owned(),
            Done::Data(Verb::Insert) => format!("INSERT 0 {count}"),
            Done::Data(verb @ (Verb::Select | Verb::Update | Verb::Delete)) => {
                format!("{verb} {count}")
            }
            Done::Data(verb) => verb.to_string(),
        });
        Ok(())
    }
}
