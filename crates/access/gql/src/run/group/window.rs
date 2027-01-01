//! What is made of each row and of those around it.

use std::num::NonZeroU64;

use leaph_gql::Value;
use leaph_gql_eval::aggregate::Accumulator;
use leaph_gql_eval::first::First;
use leaph_gql_eval::window::{Part, Rows, WindowError, parts};

use super::{accumulator, add};
use crate::plan::expr::{Expr, Fold};
use crate::plan::window::Window;
use crate::row::Row;
use crate::run::Broken;
use crate::run::eval::Sight;
use crate::run::eval::function;
use crate::run::eval::known::Known;
use crate::run::facts::gathered::weight::Weigh as _;
use crate::run::facts::gathered::{Excess, Gathered, MOST_ROWS};
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// Rows as they are seen.
struct Seen<'a> {
    sight: &'a Sight<'a>,
    rows: &'a [Row],
}

impl Seen<'_> {
    /// The row `row`.
    fn row(&self, row: usize) -> Result<&Row, Fault> {
        self.rows.get(row).ok_or(Fault::NotAList)
    }
}

impl Rows<Expr, Fold> for Seen<'_> {
    type Error = Fault;

    fn eval(&self, expr: &Expr, row: usize) -> Result<Value, Fault> {
        self.sight.eval(expr, self.row(row)?)
    }

    fn empty(&self, aggregate: &Fold) -> Result<Accumulator, Fault> {
        accumulator(aggregate)
    }

    fn fold(&self, aggregate: &Fold, row: usize, folded: &mut Accumulator) -> Result<(), Fault> {
        let row = (self.row(row)?, NonZeroU64::MIN);
        add(self.sight, aggregate, row, folded)
    }

    fn keep(&self, value: &Value) -> Result<(), Fault> {
        Ok(self.sight.making(value.weight())?)
    }
}

/// The rows of a part, and each value that is made of them, one of each row.
type Parted = (Part, Vec<Vec<Value>>);

/// `rows` with what `window` makes of them, as `known` tells of what is read.
pub(in crate::run) async fn window<G: Graph>(
    known: &mut Known<'_, G>,
    window: &Window,
    rows: &[Row],
) -> Result<Vec<Row>, Broken<G::Error>> {
    match known.settle(|sight| made(sight, window, rows)).await {
        Ok(parts) => Ok(filled(known.facts().gather(), window, parts, rows)?),
        Err(Broken::Fault(Fault::Window(WindowError::TooMany))) => Err(Broken::TooMany),
        Err(why) => Err(why),
    }
}

/// What `window` makes of `rows`, part by part.
fn made(sight: &Sight<'_>, window: &Window, rows: &[Row]) -> Result<Vec<Parted>, Fault> {
    let of = |exprs: &mut dyn Iterator<Item = &Expr>, row| {
        let values =
            exprs.map(|expr| Ok(sight.keeping(function::comparable(sight.eval(expr, row)?))?));
        values.collect::<Result<Vec<_>, Fault>>()
    };
    let keys = rows.iter().map(|row| {
        let by = of(&mut window.by.iter(), row)?;
        let order = of(&mut window.order.iter().map(|(key, _)| key), row)?;
        Ok::<_, Fault>((by, order))
    });
    let first = window.first.as_ref().map(|first| {
        let most = sight.eval(&first.most, &Row::default())?.as_i128();
        // No number is less than 1.
        let most = most.map(|most| usize::try_from(most.max(0)).unwrap_or(usize::MAX));
        Ok::<_, Fault>(most.map(|most| First { by: first.by, most }))
    });
    let first = first.transpose()?.flatten();
    let order: Vec<_> = window.order.iter().map(|(_, order)| *order).collect();
    let seen = Seen { sight, rows };
    let mut left = MOST_ROWS;
    let parts = parts(keys, &order, first)?.into_iter().map(|part| {
        let made = window.made.iter();
        let values = made.map(|(_, made)| {
            let function = (&made.function, &made.frame);
            part.values(&seen, function, &mut left)
        });
        let values = values.collect::<Result<_, _>>()?;
        Ok((part, values))
    });
    parts.collect()
}

/// Those of `rows` that are in `parts`, in their order, with what `window`
/// made of them.
fn filled(
    mut filled: Gathered<Row>,
    window: &Window,
    parts: Vec<Parted>,
    rows: &[Row],
) -> Result<Vec<Row>, Excess> {
    for (part, made) in parts {
        // They go over to the rows, where they are counted.
        let mut made: Vec<_> = made.into_iter().map(Vec::into_iter).collect();
        for row in part.rows() {
            let mut row = rows.get(*row).cloned().unwrap_or_default();
            for ((slot, _), values) in window.made.iter().zip(&mut made) {
                row.put(*slot, values.next().unwrap_or(Value::Null));
            }
            filled.push(row)?;
        }
    }
    Ok(filled.done())
}
