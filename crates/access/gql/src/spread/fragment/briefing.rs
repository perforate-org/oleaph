//! What a part of the graph tells of its vertices to those that its rows go
//! on to.
//!
//! In `(a)-->(b)-->(c)-->(a)` the part that has `b` may not have `a`. It would
//! make a row for each path to a `c`, and send it to where that is, only to
//! find no edge back there. So the part that had `a` says which vertices the
//! edges come from.

use std::collections::BTreeMap;
use std::error::Error;

use super::{Placed, Standing};
use crate::plan::{Closing, Step};
use crate::run::facts::afar::{Afar, Side};
use crate::run::graph::Graph;
use crate::run::{Broken, Run};
use crate::spread::apart::Apart;

/// Which neighbors rows have a use for where they go on.
#[derive(Debug, Default)]
pub(super) struct Briefing {
    /// What each hop wants to know, and which step that is.
    closing: Vec<(u32, Closing)>,
    /// How many of the rows that go on elsewhere were looked at.
    seen: usize,
    /// How many of them want to know of a side, and the last step that does.
    wanted: BTreeMap<Side, (usize, u32)>,
    told: Afar,
}

impl Briefing {
    /// What the rows that take `steps` want to know.
    pub(super) fn of(steps: &[Step]) -> Self {
        let hops = (0_u32..).zip(steps).filter_map(|(at, step)| {
            if let Step::Hop(hop) = step {
                Some((at, &hop.closing))
            } else {
                None
            }
        });
        let closing = hops.flat_map(|(at, closing)| closing.iter().map(move |one| (at, *one)));
        Self {
            closing: closing.collect(),
            ..Self::default()
        }
    }

    /// Reads for those of the rows that `came` somewhere since the last time
    /// what the graph of `run` has of what they want to know.
    pub(super) async fn hear<E, G>(
        &mut self,
        run: &Run<'_, G>,
        came: &[(Standing, Placed)],
    ) -> Result<(), E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        if self.closing.is_empty() {
            return Ok(());
        }
        for (standing, placed) in came.get(self.seen..).unwrap_or_default() {
            if matches!(standing, Standing::Wanting(_)) {
                self.want(run.graph(), placed);
            }
        }
        self.seen = came.len();
        let untold = self.wanted.iter();
        let untold = untold.filter(|(side, _)| !self.told.has(side));
        let untold = untold.map(|(side, (rows, _))| (*side, *rows)).collect();
        match run.ends(&untold).await {
            Ok(found) => {
                for (side, ends) in found {
                    let until = self.wanted.get(&side).map_or(0, |(_, until)| *until);
                    self.told.add(side, until, ends);
                }
                Ok(())
            }
            Err(Broken::Unread(Apart::Unread(error))) => Err(error),
            // The rows are right without it.
            Err(_) => Ok(()),
        }
    }

    /// Takes note of what `placed` wants to know of `graph`.
    fn want<G: Graph>(&mut self, graph: &G, placed: &Placed) {
        for (at, closing) in &self.closing {
            let vertex = placed.row.held(closing.with).vertex();
            let vertex = vertex.filter(|vertex| *at >= placed.step && graph.has(vertex.vgp()));
            if let Some(vertex) = vertex {
                let side = Side::of(closing, vertex);
                let (rows, until) = self.wanted.entry(side).or_default();
                *rows = rows.saturating_add(1);
                *until = (*until).max(*at);
            }
        }
    }

    /// What was read.
    pub(super) fn into_told(self) -> Afar {
        self.told
    }
}
