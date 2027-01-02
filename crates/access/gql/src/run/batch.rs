//! Carrying out a plan with the rows column by column: what a step does to
//! each row is done for all of them in one go, and none has memory of its
//! own.
//!
//! It makes what [`Run::steps`] makes of the same rows, but for the order of
//! those that no order is asked of. A step that is not for this, and whatever
//! is wrong with one, is for the rows one by one.

mod alike;
mod closing;
mod column;
mod fold;
mod hop;
mod likeness;
mod nodes;
mod sides;
mod values;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::Relaxed;

use futures_util::future::BoxFuture;
use leaph_gql::Value;

use self::alike::Alike;
use self::column::{Batch, Beside, Column};
use self::likeness::Likeness;
use self::nodes::Distinct;
use self::values::{Told, columns_of, fits, or_apart, places_of};
use super::eval::function;
use super::fault::Bounding;
use super::graph::Graph;
use super::group::wanted;
use super::{Broken, Run, Within, lookup};
use crate::plan::access::ranked::first_of;
use crate::plan::expr::{Expr, Order};
use crate::plan::lower::narrow::live_after;
use crate::plan::{Listed, Reach, Repeats, Slot, Step};
use crate::row::{Held, Part, Row};
use crate::run::facts::gathered::is_within_bounds;
use crate::run::facts::gathered::weight::Weigh;

/// How much a query may take: how many rows its steps take and make, all
/// counted together.
#[derive(Debug)]
pub struct Effort(Option<AtomicUsize>);

impl Effort {
    /// As much as it takes.
    pub const ANY: Self = Self(None);

    /// About so many rows.
    #[must_use]
    pub const fn rows(most: usize) -> Self {
        Self(Some(AtomicUsize::new(most)))
    }

    /// Has a step take or make so many `rows`, unless that is too much.
    fn spend<E>(&self, rows: usize) -> Result<(), Broken<E>> {
        let Some(left) = &self.0 else {
            return Ok(());
        };
        let spent = left.fetch_update(Relaxed, Relaxed, |left| left.checked_sub(rows));
        spent.map(|_| ()).map_err(|_| Broken::TooMuch)
    }

    /// Whether `step`, which takes rows one by one, may take any time with
    /// few of them.
    fn allows(&self, step: &Step) -> bool {
        self.0.is_none() || !matches!(step, Step::Hop(hop) if hop.reach != Reach::One)
    }
}

/// So many rows are worth a look at which of what they hold is read later.
const MANY: usize = 1 << 8;

/// The steps within a step, carried out column by column too.
struct Inner<'e>(&'e Effort);

impl<G: Graph> Within<G> for Inner<'_> {
    fn steps<'a>(
        &'a self,
        run: &'a mut Run<'_, G>,
        _nth: u32,
        steps: &'a [Step],
        began: Vec<Row>,
    ) -> BoxFuture<'a, Result<Vec<Row>, Broken<G::Error>>> {
        batched(run, steps, began, self.0)
    }
}

/// `rows`, unless they are too many.
fn bounded(rows: Batch) -> Option<Batch> {
    is_within_bounds(rows.len()).then_some(rows)
}

/// What the rows `began` come to after `steps` that `run` takes, of a graph that
/// nothing changes, for no more than `effort`.
pub(crate) fn batched<'a, G: Graph>(
    run: &'a mut Run<'_, G>,
    steps: &'a [Step],
    began: Vec<Row>,
    effort: &'a Effort,
) -> BoxFuture<'a, Result<Vec<Row>, Broken<G::Error>>> {
    Box::pin(async move {
        let _began = run.take(Weigh::weigh_all(&began))?;
        let mut lease = run.lease();
        let mut rows = Batch::of(began.clone());
        let mut ahead = steps;
        while let [step, after @ ..] = ahead {
            effort.spend(rows.len())?;
            let made = Taking(run).step(ahead, &rows).await;
            rows = if let Some(made) = made.map_err(Broken::Unread)?.and_then(bounded) {
                made
            } else if effort.allows(step) {
                let rows = rows.into_rows().into();
                let one_by_one = run.step(ahead, rows, &began, &Inner(effort)).await?;
                Batch::of(super::within_bounds(one_by_one)?)
            } else {
                return Err(Broken::TooMuch);
            };
            lease.hold(rows.weight())?;
            run.settled()?;
            effort.spend(rows.len())?;
            ahead = after;
        }
        Ok(rows.into_rows())
    })
}

/// A query that takes steps with the rows column by column.
struct Taking<'b, 'run, G>(&'b mut Run<'run, G>);

impl<G: Graph> Taking<'_, '_, G> {
    /// What `rows` come to after the first of `ahead`, the steps that are
    /// left; `None` when that is for the rows one by one.
    async fn step(&mut self, ahead: &[Step], rows: &Batch) -> Result<Option<Batch>, G::Error> {
        let [step, after @ ..] = ahead else {
            return Ok(None);
        };
        match step {
            Step::Scan(slot, listed) => self.scanned(*slot, *listed, rows, after).await,
            Step::Hop(hop) if hop.reach == Reach::One => {
                // Many rows are not to carry what no step reads.
                let live = (rows.len() > MANY).then(|| live_after(after)).flatten();
                let kept = live.map(|live| rows.with_only(&live));
                hop::hop(self.0, hop, (rows, kept.as_ref().unwrap_or(rows))).await
            }
            Step::Tally(hop, times) => hop::tally(self.0, (hop, *times), rows).await,
            Step::Filter(conditions) => self.filtered(conditions, rows).await,
            Step::Let(slot, value) => {
                let columns = columns_of(&mut self.0.known, rows, [value]).await?;
                Ok(columns.map(|columns| {
                    let mut rows = rows.clone();
                    rows.set(*slot, columns.into_iter().next().flatten());
                    rows
                }))
            }
            Step::Fold {
                by,
                sets: None,
                folds,
                times,
            } => fold::fold(self.0, (by, folds, *times), rows).await,
            Step::Alike { of, times } => Ok(Some(alike(of, *times, rows))),
            Step::Project(columns, repeats) => self.projected(columns, *repeats, rows).await,
            Step::Sort(keys) => self.sorted(keys, first_of(after), rows).await,
            Step::Slice { skip, most } => {
                let first = or_apart(self.0.number(Bounding::Offset, skip.as_ref()).await)?;
                let many = or_apart(self.0.number(Bounding::Limit, most.as_ref()).await)?;
                let (Some(first), Some(many)) = (first, many) else {
                    return Ok(None);
                };
                let places = (0_u32..).take(rows.len());
                let places = places.skip(first.unwrap_or(0));
                let places: Vec<_> = places.take(many.unwrap_or(usize::MAX)).collect();
                Ok(Some(rows.at(&places)))
            }
            Step::Seek(..)
            | Step::Lookup(..)
            | Step::DistinctNodes(..)
            | Step::Score(_)
            | Step::Worded(_)
            | Step::Nearest(_)
            | Step::Closest(_)
            | Step::Hop(_)
            | Step::Search(_)
            | Step::Census(..)
            | Step::Along(..)
            | Step::Near(..)
            | Step::Page(..)
            | Step::Leading(_)
            | Step::Unnest { .. }
            | Step::DistinctEdges(_)
            | Step::Optional(_)
            | Step::Pair { .. }
            | Step::Each { .. }
            | Step::Beside(_)
            | Step::Fixpoint(_)
            | Step::Aside(_)
            | Step::Current
            | Step::Fold { .. }
            | Step::Window(_)
            | Step::Combine { .. }
            | Step::Draw(..)
            | Step::Change(..)
            | Step::Merge(..) => Ok(None),
        }
    }

    /// As [`Self::scan`].
    async fn scanned(
        &mut self,
        slot: Slot,
        listed: Listed,
        rows: &Batch,
        after: &[Step],
    ) -> Result<Option<Batch>, G::Error> {
        if rows.len() != 1 || listed == Listed::None {
            return Ok(None);
        }
        let known = &mut self.0.known;
        // What is filtered out at once need not be listed.
        let steps = after.iter().map_while(|step| {
            let Step::Filter(conditions) = step else {
                return None;
            };
            Some(conditions)
        });
        let bounds = lookup::bounds(known.facts(), steps.flatten(), slot);
        let listed = match listed {
            Listed::With(label) if !bounds.is_empty() => {
                lookup::sifted(known, label, &bounds).await
            }
            Listed::Every | Listed::With(_) | Listed::None => {
                lookup::vertices(known, listed.label()).await
            }
        };
        Ok(or_apart(listed)?.and_then(|vertices| {
            // Each has what the one row has.
            let _led = self
                .0
                .take(rows.weight().saturating_mul(vertices.len()))
                .ok()?;
            let mut rows = rows.at(&vec![0; vertices.len()]);
            rows.put(slot, Column::Nodes(vertices.into()));
            Some(rows)
        }))
    }

    /// Those of `rows` for which each of `conditions` is true.
    async fn filtered(
        &mut self,
        conditions: &[Expr],
        rows: &Batch,
    ) -> Result<Option<Batch>, G::Error> {
        let mut rows = rows.clone();
        for condition in conditions {
            // A condition of one vertex is worked out once for each there is.
            let once = Once::reading(&rows, &places_of([condition]));
            let few = Once::few(once.as_ref(), &rows);
            let Some(mut are_so) = self.holding(condition, few).await? else {
                return Ok(None);
            };
            if let Some(once) = &once {
                are_so = once.distinct().spread(are_so);
            }
            rows = rows.only(&are_so);
        }
        Ok(Some(rows))
    }

    /// Of which of `rows` `condition` is true.
    async fn holding(
        &mut self,
        condition: &Expr,
        rows: &Batch,
    ) -> Result<Option<Vec<bool>>, G::Error> {
        if let Expr::Labeled(of, labels) = condition
            && let Expr::Bound(slot) = **of
            && let Some(fit) = fits(&self.0.known, rows, slot, labels).await?
        {
            return Ok(Some(fit));
        }
        let told = Told::of(&mut self.0.known, rows, [condition]).await?;
        Ok(told.and_then(|told| told.holds(self.0.known.facts())))
    }

    /// Rows of `columns` alone, for `rows`.
    async fn projected(
        &mut self,
        columns: &[(Slot, Expr)],
        repeats: Repeats,
        rows: &Batch,
    ) -> Result<Option<Batch>, G::Error> {
        let values = columns.iter().map(|(_, value)| value);
        // Rows with the same vertex are alike, if that is all there is to them.
        let once = match repeats {
            Repeats::Dropped => Once::reading(rows, &places_of(values.clone())),
            Repeats::Kept => None,
        };
        let rows = Once::few(once.as_ref(), rows);
        let Some(values) = columns_of(&mut self.0.known, rows, values).await? else {
            return Ok(None);
        };
        let first = (repeats == Repeats::Dropped)
            .then(|| Likeness::Equal.alike(&values, rows.len()).firsts);
        let mut made = Batch::empty(rows.len());
        for ((slot, _), column) in columns.iter().zip(values) {
            made.set(*slot, column);
        }
        Ok(Some(match first {
            Some(first) => made.at(&first),
            None => made,
        }))
    }

    /// `rows` in the order of `keys`, as [`Self::sort`] says.
    async fn sorted(
        &mut self,
        keys: &[(Expr, Order)],
        most: Option<usize>,
        rows: &Batch,
    ) -> Result<Option<Batch>, G::Error> {
        let values = keys.iter().map(|(key, _)| key);
        let Some(values) = columns_of(&mut self.0.known, rows, values).await? else {
            return Ok(None);
        };
        let mut keyed = Vec::with_capacity(rows.len());
        for (place, row) in (0_u32..).zip(0..rows.len()) {
            let held = values.iter().map(|column| {
                let held = column.as_ref().map(|column| column.held(row));
                Value::from(held.unwrap_or(Held::NOTHING))
            });
            let held: Vec<_> = held.collect();
            if function::known(&held).is_err() {
                return Ok(None);
            }
            keyed.push((place, held));
        }
        let orders: Vec<_> = keys.iter().map(|(_, order)| *order).collect();
        let sorted = wanted::sorted(keyed.into_iter(), &orders, most);
        Ok(sorted.ok().map(|places| rows.at(&places)))
    }
}

/// Those of `rows` that differ in the places `of`, and no more of them than
/// that; in `times`, how many each stands for.
fn alike(of: &[Slot], times: Option<Slot>, rows: &Batch) -> Batch {
    let columns: Vec<_> = of.iter().map(|slot| rows.column(*slot).cloned()).collect();
    let alike = Likeness::Same.alike(&columns, rows.len());
    let mut made = Batch::empty(alike.firsts.len());
    for (slot, column) in of.iter().zip(&columns) {
        let column = column.as_ref();
        made.set(
            *slot,
            column.map(|column| Arc::new(column.at(&alike.firsts))),
        );
    }
    if let Some(times) = times {
        let groups = alike.firsts.len();
        let counts = counted(&alike, &Times::of(rows, times), groups, |_| true);
        made.put(times, Column::Counts(counts));
    }
    made
}

/// Rows of which all that is read is of a vertex, one for each that they have.
struct Once<'r> {
    /// The first with each vertex.
    rows: Batch,
    /// The column of the vertices.
    nodes: &'r Arc<Column>,
    distinct: &'r Distinct,
}

impl<'r> Once<'r> {
    /// Those of `rows`, of which only what is of the vertices in `nodes`, one
    /// of their columns, is read; `None` when no two rows have the same.
    fn of(rows: &Batch, nodes: &'r Arc<Column>) -> Option<Self> {
        let Column::Nodes(each) = &**nodes else {
            return None;
        };
        let distinct = each.repeated()?;
        Some(Self {
            rows: rows.first(nodes, distinct)?,
            nodes,
            distinct,
        })
    }

    /// As [`Self::of`], where only the places `read` are read.
    fn reading(rows: &'r Batch, read: &BTreeSet<Slot>) -> Option<Self> {
        Self::of(rows, rows.base(read)?)
    }

    /// The rows to work something out for instead of `rows`, if there is `once`
    /// of these.
    fn few<'b>(once: Option<&'b Self>, rows: &'b Batch) -> &'b Batch {
        once.map_or(rows, |once| &once.rows)
    }

    /// Which of them each of the rows is.
    const fn distinct(&self) -> &'r Distinct {
        self.distinct
    }

    /// What the rows have, of which the vertex of each has what is in `each`.
    fn beside(&self, each: Arc<Column>) -> Arc<Column> {
        let nodes = Arc::clone(self.nodes);
        Arc::new(Column::Beside(Beside { nodes, each }))
    }

    /// Them, with how many rows each stands for in `times`, where the rows say
    /// that of themselves.
    fn counted(mut self, times: &Times, (slot, rows): (Slot, usize)) -> Batch {
        let mut counts = vec![0_u64; self.rows.len()];
        for row in 0..rows {
            if let Some(count) = counts.get_mut(self.distinct.place(row)) {
                *count = count.saturating_add(times.at(row));
            }
        }
        self.rows.put(slot, Column::Counts(counts));
        self.rows
    }
}

/// How many rows each row of a batch stands for.
struct Times(Option<Arc<Column>>);

impl Times {
    /// That of `rows`, which say so in `slot`.
    fn of(rows: &Batch, slot: Slot) -> Self {
        Self(rows.column(slot).cloned())
    }

    /// That of the row at `place`: itself, if it says nothing.
    fn at(&self, place: usize) -> u64 {
        let times = match self.0.as_deref() {
            Some(Column::Counts(counts)) => counts.get(place).copied(),
            Some(Column::Mixed(held)) => held.get(place).and_then(|held| match held.part() {
                Part::Value(Value::Uint64(times)) => Some(*times),
                Part::Value(_) | Part::Element(_) => None,
            }),
            Some(Column::Nodes(_) | Column::Edges(_) | Column::Beside(_)) | None => None,
        };
        times.unwrap_or(1).max(1)
    }
}

/// How many rows stand in each of the `groups` groups of `alike`, of those that
/// `count`.
fn counted(alike: &Alike, times: &Times, groups: usize, count: impl Fn(usize) -> bool) -> Vec<u64> {
    let mut counts = vec![0_u64; groups];
    for (place, group) in alike.groups.iter().enumerate() {
        let count = if count(place) { times.at(place) } else { 0 };
        let there = usize::try_from(*group).ok();
        if let Some(sum) = there.and_then(|there| counts.get_mut(there)) {
            *sum = sum.saturating_add(count);
        }
    }
    counts
}

#[cfg(test)]
mod tests;
