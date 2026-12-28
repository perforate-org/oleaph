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
mod nodes;
mod sides;
mod values;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::Relaxed;

use futures_util::future::BoxFuture;
use leaph_gql::Value;

use self::alike::{Alike, Likeness};
use self::column::{Batch, Beside, Column};
use self::nodes::Distinct;
use self::values::{Told, fits, or_apart, places_of};
use super::eval::function;
use super::graph::Graph;
use super::group::wanted;
use super::{Broken, Run, Within, is_within_bounds, lookup};
use crate::plan::expr::{Expr, Order};
use crate::plan::narrow::live_after;
use crate::plan::ranked::first_of;
use crate::plan::{Listed, Reach, Repeats, Slot, Step};
use crate::row::Row;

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
        run.batched(steps, began, self.0)
    }
}

/// `rows`, unless they are too many.
fn bounded(rows: Batch) -> Option<Batch> {
    is_within_bounds(rows.len()).then_some(rows)
}

impl<G: Graph> Run<'_, G> {
    /// What the rows `began` come to after `steps`, of a graph that nothing
    /// changes, for no more than `effort`.
    pub(crate) fn batched<'a>(
        &'a mut self,
        steps: &'a [Step],
        began: Vec<Row>,
        effort: &'a Effort,
    ) -> BoxFuture<'a, Result<Vec<Row>, Broken<G::Error>>> {
        Box::pin(async move {
            let mut rows = Batch::of(began.clone());
            let mut ahead = steps;
            while let [step, after @ ..] = ahead {
                effort.spend(rows.len())?;
                let made = self.taken(ahead, &rows).await.map_err(Broken::Unread)?;
                rows = if let Some(made) = made.and_then(bounded) {
                    made
                } else if effort.allows(step) {
                    let rows = rows.into_rows().into();
                    let made = self.step(ahead, rows, &began, &Inner(effort)).await?;
                    Batch::of(super::within_bounds(made)?)
                } else {
                    return Err(Broken::TooMuch);
                };
                effort.spend(rows.len())?;
                ahead = after;
            }
            Ok(rows.into_rows())
        })
    }

    /// What `rows` come to after the first of `ahead`, the steps that are
    /// left; `None` when that is for the rows one by one.
    async fn taken(&mut self, ahead: &[Step], rows: &Batch) -> Result<Option<Batch>, G::Error> {
        let [step, after @ ..] = ahead else {
            return Ok(None);
        };
        match step {
            Step::Scan(slot, listed) => self.scanned(*slot, *listed, rows).await,
            Step::Hop(hop) if hop.reach == Reach::One => {
                // Many rows are not to carry what no step reads.
                let live = (rows.len() > MANY).then(|| live_after(after)).flatten();
                let kept = live.map(|live| rows.with_only(&live));
                hop::hop(self, hop, (rows, kept.as_ref().unwrap_or(rows))).await
            }
            Step::Tally(hop, times) => hop::tally(self, (hop, *times), rows).await,
            Step::Filter(conditions) => self.filtered(conditions, rows).await,
            Step::Let(slot, value) => {
                let columns = self.columns(rows, [value]).await?;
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
            } => fold::fold(self, (by, folds, *times), rows).await,
            Step::Alike { of, times } => Ok(Some(alike(of, *times, rows))),
            Step::Project(columns, repeats) => self.projected(columns, *repeats, rows).await,
            Step::Sort(keys) => self.sorted(keys, first_of(after), rows).await,
            Step::Slice { skip, most } => {
                let numbers = [
                    self.number(skip.as_ref()).await,
                    self.number(most.as_ref()).await,
                ];
                let [skip, most] = numbers.map(or_apart);
                let (Some(skip), Some(most)) = (skip?, most?) else {
                    return Ok(None);
                };
                let places = (0_u32..).take(rows.len());
                let places = places.skip(skip.unwrap_or(0));
                let places: Vec<_> = places.take(most.unwrap_or(usize::MAX)).collect();
                Ok(Some(rows.at(&places)))
            }
            _ => Ok(None),
        }
    }

    /// As [`Self::scan`].
    async fn scanned(
        &mut self,
        slot: Slot,
        listed: Listed,
        rows: &Batch,
    ) -> Result<Option<Batch>, G::Error> {
        if rows.len() != 1 || listed == Listed::None {
            return Ok(None);
        }
        let listed = lookup::vertices(&mut self.known, listed.label()).await;
        Ok(or_apart(listed)?.map(|vertices| {
            let mut rows = rows.at(&vec![0; vertices.len()]);
            rows.put(slot, Column::Nodes(vertices.into()));
            rows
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
            let few = once.as_ref().map_or(&rows, |once| &once.rows);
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
            && let Some(fit) = fits(&self.known, rows, slot, labels).await?
        {
            return Ok(Some(fit));
        }
        let told = Told::of(&mut self.known, rows, [condition]).await?;
        Ok(told.and_then(|told| told.holds(self.known.facts())))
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
        let rows = once.as_ref().map_or(rows, |once| &once.rows);
        let Some(values) = self.columns(rows, values).await? else {
            return Ok(None);
        };
        let first = (repeats == Repeats::Dropped)
            .then(|| Alike::of(&values, rows.len(), Likeness::Equal).firsts);
        let mut rows = Batch::empty(rows.len());
        for ((slot, _), column) in columns.iter().zip(values) {
            rows.set(*slot, column);
        }
        Ok(Some(first.map_or(rows.clone(), |first| rows.at(&first))))
    }

    /// `rows` in the order of `keys`, as [`Self::sort`] says.
    async fn sorted(
        &mut self,
        keys: &[(Expr, Order)],
        most: Option<usize>,
        rows: &Batch,
    ) -> Result<Option<Batch>, G::Error> {
        let values = keys.iter().map(|(key, _)| key);
        let Some(values) = self.columns(rows, values).await? else {
            return Ok(None);
        };
        let mut keyed = Vec::with_capacity(rows.len());
        for (place, row) in (0_u32..).zip(0..rows.len()) {
            let held = values.iter().map(|column| match column {
                Some(column) => column.held(row).into_value(),
                None => Value::Null,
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
    let alike = Alike::of(&columns, rows.len(), Likeness::Same);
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
            Some(Column::Mixed(held)) => held.get(place).and_then(|held| match held {
                crate::row::Held::Value(Value::Uint64(times)) => Some(*times),
                _ => None,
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
        let held = usize::try_from(*group).ok();
        if let Some(held) = held.and_then(|group| counts.get_mut(group)) {
            *held = held.saturating_add(count);
        }
    }
    counts
}
