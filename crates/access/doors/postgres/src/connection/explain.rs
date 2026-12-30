//! What is told of how a statement is answered.

use std::iter;
use std::time::Duration;

use leaph_sql::{Outcome, PlanFormat, Verb};
use oleaph_gql::{Answer, Explained, ResultColumn, Telling};
use oleaph_query::Value;

use crate::kind::{Kind, Scalar};

/// The column that plans are told in.
pub(super) const COLUMN: &str = "QUERY PLAN";

/// What `EXPLAIN` is to tell of a statement.
#[derive(Debug, Clone, Copy)]
pub(super) struct Explaining {
    outcome: Outcome,
    format: PlanFormat,
}

/// What came of a statement that was answered: how many rows, and when.
#[derive(Debug, Clone, Copy)]
pub(super) struct Came {
    rows: usize,
    after: Duration,
}

impl Came {
    /// That `answer` came `after` so long.
    pub(super) fn new(answer: &Answer, after: Duration) -> Self {
        Self {
            rows: answer.rows().len(),
            after,
        }
    }

    /// The milliseconds that it took, as they are written.
    fn millis(self) -> String {
        let micros = self.after.as_micros();
        let (whole, part) = (
            micros.checked_div(1000).unwrap_or_default(),
            micros.checked_rem(1000).unwrap_or_default(),
        );
        format!("{whole}.{part:03}")
    }

    /// The same as a number.
    fn time(self) -> Value {
        self.millis().parse().map_or(Value::Null, Value::Float64)
    }

    /// How many rows came.
    fn count(self) -> Value {
        i64::try_from(self.rows).map_or(Value::Null, Value::Int64)
    }
}

impl Explaining {
    /// That of `EXPLAIN`, which asks for this `outcome` in this `format`.
    pub(super) const fn new(outcome: Outcome, format: PlanFormat) -> Self {
        Self { outcome, format }
    }

    /// Whether the statement is answered.
    pub(super) const fn outcome(self) -> Outcome {
        self.outcome
    }

    /// What the plan is written as.
    pub(super) const fn kind(self) -> Kind {
        match self.format {
            PlanFormat::Text => Kind::TEXT,
            PlanFormat::Json | _ => Kind::One(Scalar::Json),
        }
    }

    /// The rows that tell of `explained`, and what `came` of it if it was
    /// answered.
    pub(super) fn told(self, explained: &Explained, came: Option<Came>) -> Answer {
        let rows = match self.format {
            PlanFormat::Text => lines(explained, came),
            PlanFormat::Json | _ => vec![document(explained, came)],
        };
        let rows = rows.into_iter().map(|row| vec![row]);
        Answer::new(vec![ResultColumn::new(COLUMN.to_owned())], rows.collect())
    }
}

/// Whether a statement that is to do `verb` has a plan.
pub(super) const fn is_planned(verb: Verb) -> bool {
    matches!(
        verb,
        Verb::Select | Verb::Insert | Verb::Update | Verb::Delete | Verb::Merge
    )
}

/// The lines that tell of `explained`.
fn lines(explained: &Explained, came: Option<Came>) -> Vec<Value> {
    let mut lines: Vec<_> = explained
        .to_string()
        .lines()
        .map(ToOwned::to_owned)
        .collect();
    if let Some(came) = came {
        let (rows, millis) = (came.rows, came.millis());
        if let Some(first) = lines.first_mut() {
            *first = format!("{first}  (actual time={millis}..{millis} rows={rows} loops=1)");
        }
        lines.push(format!("Execution Time: {millis} ms"));
    }
    lines.into_iter().map(Value::Text).collect()
}

/// The document that tells of `explained`: a list of one.
fn document(explained: &Explained, came: Option<Came>) -> Value {
    let actual = came.into_iter().flat_map(|came| {
        [
            ("Actual Total Time", came.time()),
            ("Actual Rows", came.count()),
            ("Actual Loops", Value::Int64(1)),
        ]
    });
    let plan = plan(explained, actual);
    let took = came.map(|came| ("Execution Time", came.time()));
    let whole = iter::once(("Plan", plan)).chain(took);
    Value::List(vec![record(whole)])
}

/// The record that tells of `explained` and `more` of it.
fn plan(explained: &Explained, more: impl Iterator<Item = (&'static str, Value)>) -> Value {
    let text = |text: &str| Value::Text(text.to_owned());
    let named = [
        ("Relation Name", explained.of_table()),
        ("Index Name", explained.index()),
    ];
    let named = named.into_iter();
    let named = named.filter_map(|(what, name)| Some((what, text(name?))));
    let told = explained.told().map(|(what, telling)| match telling {
        Telling::One(one) => (what, text(one)),
        Telling::Each(each) => (
            what,
            Value::List(each.iter().map(|one| text(one)).collect()),
        ),
    });
    let from = explained
        .from()
        .iter()
        .map(|from| plan(from, iter::empty()));
    let from: Vec<_> = from.collect();
    let from = (!from.is_empty()).then_some(("Plans", Value::List(from)));
    let kind = iter::once(("Node Type", text(explained.kind())));
    record(kind.chain(named).chain(told).chain(more).chain(from))
}

/// The record of `fields`.
fn record(fields: impl Iterator<Item = (&'static str, Value)>) -> Value {
    let fields = fields.map(|(name, value)| (name.to_owned(), value));
    Value::Record(fields.collect())
}
