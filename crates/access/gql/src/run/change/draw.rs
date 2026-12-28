//! Values that are drawn: what comes out new each time it is asked for.

use leaph_gql::Value;
use leaph_gql::value::uuid::Uuid;

use crate::catalog::table::preset::{Mint, Uuids};
use crate::catalog::table::sequence::{Resume, Sequence};
use crate::plan::change::Drawing;
use crate::plan::expr::Expr;
use crate::row::Row;
use crate::run::eval::known::Known;
use crate::run::graph::{Counted, Graph};
use crate::run::{Broken, Fault};

/// One value of `drawing` for each of `rows`.
pub(in crate::run) async fn drawn<G: Graph>(
    known: &mut Known<'_, G>,
    drawing: &Drawing,
    rows: &[Row],
) -> Result<Vec<Value>, Broken<G::Error>> {
    if let Drawing::Set(sequence, exprs) = drawing {
        return set(known, *sequence, exprs, rows).await;
    }
    let (graph, _) = known.parts();
    match drawing {
        Drawing::Uuid(uuids) => minted(graph, Mint::Uuid(*uuids), rows.len()).await,
        Drawing::Next(sequence) => minted(graph, Mint::Number(*sequence), rows.len()).await,
        Drawing::Fraction | Drawing::Set(..) => {
            let made = random(graph, Uuids::Random, rows.len())?.into_iter();
            Ok(made.map(|uuid| Value::Float64(fraction(uuid))).collect())
        }
    }
}

/// `count` new ones of `mint`, as `graph` makes them.
pub(super) async fn minted<G: Graph>(
    graph: &G,
    mint: Mint,
    count: usize,
) -> Result<Vec<Value>, Broken<G::Error>> {
    let sequence = match mint {
        Mint::Number(sequence) => sequence,
        Mint::Uuid(uuids) => {
            let made = random(graph, uuids, count)?;
            return Ok(made.into_iter().map(Value::Uuid).collect());
        }
    };
    if count == 0 {
        return Ok(Vec::new());
    }
    let numbers = graph.numbers(sequence, count).await;
    match numbers.map_err(Broken::Unread)? {
        Counted::Done(numbers) if numbers.len() == count => {
            Ok(numbers.into_iter().map(Value::Int64).collect())
        }
        Counted::Done(_) => Err(Broken::Lost),
        Counted::Spent => Err(Fault::Spent(sequence).into()),
        Counted::Gone => Err(Fault::Unlaid.into()),
    }
}

/// `count` new ones of `uuids`, by what `graph` has that is random.
fn random<G: Graph>(graph: &G, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, Broken<G::Error>> {
    let made = graph.uuids(uuids, count).map_err(Broken::Unread)?;
    if made.len() == count {
        Ok(made)
    } else {
        Err(Broken::Certain)
    }
}

/// What `sequence` is set to for each of `rows`, by what `exprs` come to.
async fn set<G: Graph>(
    known: &mut Known<'_, G>,
    sequence: Sequence,
    exprs: &[Expr; 2],
    rows: &[Row],
) -> Result<Vec<Value>, Broken<G::Error>> {
    let [to, how] = exprs;
    let all = known.settle(|sight| {
        let of = |row: &Row| {
            Ok(match (sight.eval(to, row)?, sight.eval(how, row)?) {
                (Value::Int64(number), Value::Bool(true)) => Some((number, Resume::After)),
                (Value::Int64(number), Value::Bool(false)) => Some((number, Resume::With)),
                _ => None,
            })
        };
        rows.iter().map(of).collect::<Result<Vec<_>, Fault>>()
    });
    let all = all.await?;
    let mut numbers = all.iter().flatten().map(|(one, _)| *one);
    if let Some(number) = numbers.find(|one| !sequence.admits(*one)) {
        return Err(Fault::Beyond(sequence, number).into());
    }
    // Each is set over by the one after it, before anybody can tell.
    if let Some((number, resume)) = all.iter().flatten().next_back() {
        let (graph, _) = known.parts();
        let set = graph.resume(sequence, *number, *resume).await;
        if set.map_err(Broken::Unread)? == Counted::Gone {
            return Err(Fault::Unlaid.into());
        }
    }
    let values = all.into_iter();
    let values = values.map(|set| set.map_or(Value::Null, |(one, _)| Value::Int64(one)));
    Ok(values.collect())
}

/// A number from 0 up to 1, without 1, by the random bits of `uuid`.
#[expect(
    clippy::float_arithmetic,
    reason = "a number from 1 up to 2 less 1 is not rounded"
)]
fn fraction(uuid: Uuid) -> f64 {
    /// The digits of a number, without what tells its size.
    const DIGITS: u64 = 0x000f_ffff_ffff_ffff;
    let [_, _, _, _, _, _, _, _, last @ ..] = uuid.into_bytes();
    // The last bits of a UUID of version 4 are random. These are of a number from 1 up to 2.
    let digits = u64::from_be_bytes(last) & DIGITS;
    f64::from_bits(1_f64.to_bits().wrapping_add(digits)) - 1.0
}

#[cfg(test)]
mod tests {
    use leaph_gql::value::uuid::Uuid;

    use super::fraction;

    #[test]
    fn a_fraction_is_of_the_random_bits_and_below_one() {
        let of = |last: [u8; 7]| {
            let mut bytes = [0xff; 16];
            bytes[9..].copy_from_slice(&last);
            fraction(Uuid::from_bytes(bytes)).to_bits()
        };
        assert_eq!(of([0xf0, 0, 0, 0, 0, 0, 0]), 0.0_f64.to_bits());
        assert_eq!(of([0x08, 0, 0, 0, 0, 0, 0]), 0.5_f64.to_bits());
        assert_eq!(of([0, 0, 0, 0, 0, 0, 1]), f64::EPSILON.to_bits());
        assert_eq!(of([0xff; 7]), (1.0 - f64::EPSILON).to_bits());
    }
}
