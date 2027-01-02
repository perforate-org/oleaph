//! The answer of a query a page at a time, for whoever could not hold it whole.
//!
//! Rows go through the last steps of a plan each by itself, but for how many
//! of them there are to be. So once those that come before are done, any few of
//! the rows can go all the way to the answer before the next do.

mod level;

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

use self::level::{Level, Source};
use super::Answer;
use crate::plan::Step;
use crate::query::{Found, Query};
use crate::row::Row;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::fault::{Bounding, Fault};
use crate::run::{Broken, Run};
use crate::spread::{Once, Parted, Reached, Spread};

/// What is left of the answer of a query.
#[derive(Debug)]
pub struct Pages {
    /// What is left, each of these made of a row of the one before it: that
    /// one led to too many to go on with at once. The last is told first.
    levels: Vec<Level>,
    /// The steps from there on that go by what rows before came to.
    stations: Stations,
    /// How many rows the first page of a level begins with.
    first: NonZeroUsize,
}

/// The steps that go by what rows before came to, by their places.
type Stations = BTreeMap<usize, Station>;

/// What a step keeps from one page to the next.
#[derive(Debug, Clone)]
enum Station {
    /// How many rows it skips yet, and lets through.
    Slice(Slice),
    /// What it found once for all rows.
    Beside(Arc<Once>),
}

#[derive(Debug, Clone, Copy)]
struct Slice {
    skip: usize,
    most: usize,
}

impl Slice {
    /// Those of `rows` that it lets through, the next that come to it.
    fn cut(&mut self, rows: Vec<Row>) -> Vec<Row> {
        let came = rows.len();
        let rows = rows.into_iter().skip(self.skip).take(self.most);
        let rows: Vec<_> = rows.collect();
        self.skip = self.skip.saturating_sub(came);
        self.most = self.most.saturating_sub(rows.len());
        rows
    }
}

impl Pages {
    /// All that comes before the first page of what `query` finds in `graph`. Each
    /// page is to be asked of the same graph, as it was at the same moment.
    ///
    /// Of a query that ends with reading, as one of all vertices with a label,
    /// that is little more than which these are. One that ends with sorting or
    /// grouping has done so.
    ///
    /// The `first` page begins with so many rows, and the next with more or less
    /// as they are [told](Self::told) to be small or large.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn of<G: Parted>(
        query: &Query,
        graph: &G,
        first: NonZeroUsize,
    ) -> Result<Self, Broken<G::Error>> {
        let steps = query.steps();
        let goes_on =
            |step: &Step| step.is_by_row() || matches!(step, Step::Slice { .. } | Step::Beside(_));
        let last = steps.iter().rposition(|step| !goes_on(step));
        let cut = last.map_or(0, |last| last.saturating_add(1));
        let mut run = query.begun(graph);
        let spread = query.over(graph);
        let began = Reached::new(vec![Row::default()]);
        let mut reached = spread.on(&mut run, steps, began, cut).await?;
        let mut stations = BTreeMap::new();
        for (at, step) in steps.iter().enumerate().skip(cut) {
            if let Step::Slice { skip, most } = step {
                let skip = run
                    .number(Bounding::Offset, skip.as_ref())
                    .await?
                    .unwrap_or(0);
                let most = run
                    .number(Bounding::Limit, most.as_ref())
                    .await?
                    .unwrap_or(usize::MAX);
                let _none = stations.insert(at, Station::Slice(Slice { skip, most }));
            } else if let Step::Beside(_) = step {
                let _none = stations.insert(at, Station::Beside(Arc::default()));
            }
        }
        // What the plan begins with finds all the rows of the first one.
        let all = match steps.get(cut) {
            Some(Step::Scan(slot, listed)) if cut == 0 => {
                reached = reached.with(1, Vec::new());
                Source::Vertices(*slot, run.listed(*listed).await?)
            }
            Some(step) if cut == 0 && step.is_by_row() => {
                let rows = run.together(step, &reached.take()).await?;
                reached = reached.with(1, Vec::new());
                Source::Rows(rows)
            }
            _ => Source::Rows(reached.take()),
        };
        let lease = run.take(all.weight())?;
        Ok(Self {
            levels: vec![Level::new(all, reached, first, lease)],
            stations,
            first,
        })
    }

    /// The next page, of the same `query` in the same `graph`. It may have no
    /// rows though others follow.
    ///
    /// # Errors
    ///
    /// [`Broken`].
    pub async fn next<'q, G: Parted>(
        &mut self,
        query: &'q Query,
        graph: &'q G,
    ) -> Result<Found<'q, 'q, G>, Broken<G::Error>> {
        let steps = query.steps();
        loop {
            // The first is kept, for a page without rows.
            while let [_, .., last] = self.levels.as_slice()
                && self.is_over(last)
            {
                let _over = self.levels.pop();
            }
            let Some(level) = self.levels.last_mut() else {
                let run = query.begun(graph);
                let lease = run.take(0)?;
                return Ok(Found::came(query, run, Vec::new(), lease));
            };
            let mut next = level.next();
            let fitted = fitted((query, graph), level, &self.stations, &mut next).await;
            let (run, rows, stations) = match fitted {
                Err(broken @ (Broken::TooMany | Broken::Fault(Fault::Crowded))) => {
                    let made = self.stepped(query, graph, next).await?;
                    self.levels.push(made.ok_or(broken)?);
                    continue;
                }
                fitted => fitted?,
            };
            self.stations = stations;
            let lease = run.take(Weigh::weigh_all(&rows))?;
            let (page, rest) = level.made(next.len(), (rows, lease), steps.len());
            self.levels.extend(rest);
            let lease = run.take(Weigh::weigh_all(&page))?;
            return Ok(Found::came(query, run, page, lease));
        }
    }

    /// What the next step alone makes of `rows`, those that the last level goes
    /// on with; `None` when there is none.
    async fn stepped<G: Parted>(
        &mut self,
        query: &Query,
        graph: &G,
        rows: Vec<Row>,
    ) -> Result<Option<Level>, Broken<G::Error>> {
        let steps = query.steps();
        let Some(level) = self.levels.last_mut() else {
            return Ok(None);
        };
        let at = level.at();
        let Some(step) = steps.get(at) else {
            return Ok(None);
        };
        let mut run = query.begun(graph);
        let count = rows.len();
        let rows = match self.stations.get_mut(&at) {
            Some(station) => {
                let spread = query.over(graph);
                station.pass(&spread, &mut run, (steps, at), rows).await?
            }
            None => run.together(step, &rows).await?,
        };
        let lease = run.take(Weigh::weigh_all(&rows))?;
        Ok(Some(level.stepped(count, (rows, lease), self.first)))
    }

    /// Whether there is no more.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.levels.iter().all(|level| self.is_over(level))
    }

    /// Whether nothing of `level` is to come to anything any more.
    fn is_over(&self, level: &Level) -> bool {
        let is_shut =
            |station: &Station| matches!(station, Station::Slice(slice) if slice.most == 0);
        let mut ahead = self.stations.range(level.at()..);
        level.is_empty() || ahead.any(|(_, station)| is_shut(station))
    }

    /// The last page came to `answer`, and the next is to be as large as one
    /// should.
    pub fn told(&mut self, answer: &Answer) {
        if let Some(level) = self.levels.last_mut() {
            level.told(Weigh::weigh_all(answer.rows().iter().flatten()));
        }
    }
}

impl Station {
    /// What the `rows` that are next at the step `at` of `steps`, which it is of,
    /// come to there.
    async fn pass<G: Parted>(
        &mut self,
        spread: &Spread<'_, G>,
        run: &mut Run<'_, G>,
        (steps, at): (&[Step], usize),
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        match self {
            Self::Slice(slice) => Ok(slice.cut(rows)),
            Self::Beside(once) => spread.beside(run, (steps, at), rows, once).await,
        }
    }
}

/// What `next`, rows of `level`, come to in the end, and what the `stations` keep
/// then. Each may lead to many: as long as that is too much, only the first half
/// of `next` stays.
async fn fitted<'q, G: Parted>(
    (query, graph): (&'q Query, &'q G),
    level: &Level,
    stations: &Stations,
    next: &mut Vec<Row>,
) -> Result<(Run<'q, G>, Vec<Row>, Stations), Broken<G::Error>> {
    loop {
        let mut run = query.begun(graph);
        let mut stations = stations.clone();
        let rows = level.reached(next.clone());
        let rows = carried(query, &mut run, rows, &mut stations).await;
        let half = next.len().midpoint(0);
        match rows {
            Err(Broken::TooMany | Broken::Fault(Fault::Crowded)) if half > 0 => {
                next.truncate(half);
            }
            rows => return Ok((run, rows?, stations)),
        }
    }
}

/// What some rows that `reached` a step of `query` come to in the end, by what
/// the `stations` kept.
async fn carried<G: Parted>(
    query: &Query,
    run: &mut Run<'_, G>,
    mut reached: Reached,
    stations: &mut Stations,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let steps = query.steps();
    let spread = query.over(run.graph());
    for (at, station) in stations.range_mut(reached.at()..) {
        reached = spread.on(run, steps, reached, *at).await?;
        let rows = reached.take();
        let rows = station.pass(&spread, run, (steps, *at), rows).await?;
        reached = reached.with(at.saturating_add(1), rows);
    }
    let mut reached = spread.on(run, steps, reached, steps.len()).await?;
    Ok(reached.take())
}
