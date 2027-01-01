//! The walks between vertices of rows whose edges cost the least.

use std::collections::BTreeSet;

use futures_util::future::try_join;
use leaph_gql::Value;
use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql_eval::cast::eval_cast_expr;
use leaph_gql_planner::plan::PathEnds;
use oleaph_graph::GlobalVertexId;
use oleaph_paths::{Cheapest, Cost, Priced, Side, Wanted};
use oleaph_shares::Full;

use super::shortest::{Ends, back, goal, hold, is_ring, kept, lead, rows};
use super::walks::asking;
use super::{chosen, once};
use crate::plan::{Asked, Hop, Landing, Once, Price, Walks};
use crate::row::Row;
use crate::row::element::{Edge, Element};
use crate::run::Broken;
use crate::run::eval::known::Known;
use crate::run::facts::gathered::weight::Weigh as _;
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// The edges that lead on from each vertex, what each costs, and where to.
type Led = Priced<GlobalVertexId, Edge>;

/// A vertex, and the edges that lead on from it and where to.
type Steps = (GlobalVertexId, Vec<(Edge, GlobalVertexId)>);

/// A row for each of `walks`, which are those that cost the least by `price`, that `hop` takes
/// from the vertex beside one of `starts` to the one that the row wants, or to any.
pub(super) async fn cheapest<G: Graph>(
    known: &mut Known<'_, G>,
    (hop, walks, price): (&Hop, &Walks, &Price),
    starts: &[(&Row, GlobalVertexId)],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let wanted = Wanted::new(kept(walks), back(hop, walks)).long(walks.least, walks.most);
    // What an edge costs is the same either way, and so is what is asked of it alone.
    let is_mirrored = walks.asked.iter().all(Asked::is_of_edge);
    let wanted = if is_mirrored {
        wanted.mirrored()
    } else {
        wanted
    };
    // Only one that is longer than it need be may have to go around what it came to.
    let heeded = if walks.least <= 1 {
        Once::Nothing
    } else {
        walks.once
    };
    let is_plain = walks.are_first() && heeded == Once::Nothing;
    let wanted = if is_plain {
        wanted
    } else {
        wanted.ranked(chosen(walks.chosen), once(walks.once))
    };
    let may_be =
        |ends: &Ends| !is_ring(walks, *ends) || walks.once != Once::Vertices(PathEnds::Apart);
    let (ends, around): (Vec<_>, Vec<_>) = match hop.to {
        Landing::Meet(_) => (
            starts.iter().filter_map(|start| goal(hop, start)).collect(),
            Vec::new(),
        ),
        Landing::Fill(_) => {
            let around: Vec<_> = starts.iter().map(|(_, start)| *start).collect();
            let back = around.iter().map(|start| (*start, *start));
            (back.filter(|ends| is_ring(walks, *ends)).collect(), around)
        }
    };
    let ends = ends.into_iter().filter(may_be);
    let mut search = Cheapest::new(wanted, ends, around);
    let mut lease = known.facts().lease();
    while !search.is_over() {
        let sides = [Side::Begin, Side::End].map(|side| search.wanted(side));
        let [begin, end] = priced(known, (hop, walks, price), &sides).await?;
        search.found(begin, end, |held| hold(&mut lease, held))?;
    }
    let reached = |start| search.reached(start);
    let ways = |between, most| search.ways(between, most);
    Ok(rows(known.facts(), (hop, walks), starts, (reached, ways))?)
}

/// The edges that `hop` takes from each vertex of the first of `sides`, and to each of the
/// second, with what each costs by `price`. Those that one of `walks` may not take are left out.
async fn priced<G: Graph>(
    known: &mut Known<'_, G>,
    (hop, walks, price): (&Hop, &Walks, &Price),
    [begin, end]: &[BTreeSet<GlobalVertexId>; 2],
) -> Result<[Led; 2], Broken<G::Error>> {
    let mut lease = known.facts().lease();
    let ((ahead, _ahead), (back, _back)) = {
        let source = known.parts();
        let ahead = lead(source, (hop, hop.along), begin);
        try_join(ahead, lead(source, (hop, hop.along.back()), end)).await?
    };
    let (ahead, back): (Vec<_>, Vec<_>) = (ahead.into_iter().collect(), back.into_iter().collect());
    let edged = |edge, ends| {
        let mut row = asking(&walks.asked, Row::default(), edge, ends);
        row.put(price.edge, Element::Edge(edge));
        row
    };
    let mut each = |lead: &[Steps], side| {
        let steps = lead
            .iter()
            .flat_map(|(at, steps)| steps.iter().map(move |step| (*at, *step)));
        let taken = steps.map(|(at, (edge, far))| {
            let row = match side {
                Side::Begin => edged(edge, [at, far]),
                Side::End => edged(edge, [far, at]),
            };
            // What the edge costs, and what there is of it then, are held beside the row.
            let beside = size_of::<(Option<Value>, Edge, Cost, GlobalVertexId)>();
            lease.add(row.weight().saturating_add(beside))?;
            Ok(row)
        });
        taken.collect::<Result<Vec<_>, Full>>()
    };
    let rows = [each(&ahead, Side::Begin)?, each(&back, Side::End)?];
    let costs = known.settle(|sight| {
        let costs = rows.iter().flatten().map(|row| {
            let mut asked = walks.asked.iter();
            let is_open = asked.try_fold(true, |is_open, one| {
                Ok::<_, Fault>(is_open && sight.all(&one.conditions, row)?)
            });
            is_open?.then(|| sight.eval(&price.cost, row)).transpose()
        });
        costs.collect::<Result<Vec<_>, _>>()
    });
    let mut costs = costs.await?.into_iter();
    let mut with_costs = |lead: Vec<Steps>| -> Result<Led, Fault> {
        let all = lead.into_iter().map(|(vertex, steps)| {
            let mut priced = Vec::with_capacity(steps.len());
            for (edge, far) in steps {
                let value = costs.next().flatten();
                let cost = value.map(cost).transpose()?.flatten();
                priced.extend(cost.map(|cost| (edge, cost, far)));
            }
            Ok((vertex, priced))
        });
        all.collect()
    };
    Ok([with_costs(ahead)?, with_costs(back)?])
}

/// What an edge costs, as `value` says; `None` if no walk takes it, as that is NULL.
fn cost(value: Value) -> Result<Option<Cost>, Fault> {
    if matches!(value, Value::Null) {
        return Ok(None);
    }
    let exact = ValueType::Decimal {
        keyword: Keyword::new(""),
        precision: None,
        scale: None,
    };
    let number = value.is_numeric().then(|| eval_cast_expr(value, &exact));
    let Some(Ok(Value::Decimal(number))) = number else {
        return Err(Fault::Costless);
    };
    let one = |places: u32| 10_u128.checked_pow(places);
    let counted = |digits: u128, places: u32| {
        // One that is more than nothing is no less than the last place.
        let digits = match places.checked_sub(Cost::PLACES) {
            Some(beyond) => digits.checked_div(one(beyond)?)?,
            None => digits.checked_mul(one(Cost::PLACES.saturating_sub(places))?)?,
        };
        u64::try_from(digits).ok()
    };
    let told = || {
        let digits = u128::try_from(number.mantissa())
            .ok()
            .filter(|digits| *digits > 0)?;
        let (places, whole) = (number.scale(), one(number.scale())?);
        let parts = counted(digits.checked_rem(whole)?, places)?;
        let whole = u64::try_from(digits.checked_div(whole)?).ok()?;
        Cost::new(whole, parts).or_else(|| Cost::new(0, 1))
    };
    told().map(Some).ok_or(Fault::Costless)
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_paths::Cost;

    use super::cost;
    use crate::run::fault::Fault;

    #[test]
    fn a_cost_is_the_number_that_is_written() {
        let decimal = |text: &str| Value::Decimal(text.parse().unwrap());
        let half = 5_000_000_000_000_000_000;
        for (value, whole, parts) in [
            (Value::Int64(7), 7, 0),
            (Value::Uint64(u64::MAX), u64::MAX, 0),
            (Value::Float64(0.1), 0, 1_000_000_000_000_000_000),
            (Value::Float32(2.5), 2, half),
            (decimal("2.50"), 2, half),
            (decimal("3.0000000000000000001"), 3, 1),
            (decimal("3.00000000000000000019"), 3, 1),
            (decimal("0.00000000000000000000001"), 0, 1),
        ] {
            assert_eq!(
                cost(value.clone()),
                Ok(Cost::new(whole, parts)),
                "{value:?}"
            );
        }
        assert_eq!(cost(Value::Null), Ok(None));
    }

    #[test]
    fn what_is_no_cost_is_refused() {
        for value in [
            Value::Int64(0),
            Value::Int64(-1),
            Value::Float64(f64::NAN),
            Value::Float64(f64::INFINITY),
            Value::Float64(18_446_744_073_709_552_000.0),
            Value::Text("1".to_owned()),
            Value::Bool(true),
        ] {
            assert_eq!(cost(value.clone()), Err(Fault::Costless), "{value:?}");
        }
    }
}
