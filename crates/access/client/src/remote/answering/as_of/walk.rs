//! Hops from vertex to vertex, taken as far as a shard leads.

use std::slice;

use oleaph_gql::Stage;
use oleaph_graph::{Ask as _, GlobalVertexId, Neighbors, Step};
use oleaph_storage::Keys;

use super::part::{Part, Unread};
use super::{Blind, MOST_AT_ONCE, TURNS};
use crate::remote::{Common, MOST_LATEST, Reached, Walk, Walked};

/// What `common` finds in `part`, or why nothing.
pub(super) fn common<M: Keys>(
    part: &Part<'_, M>,
    common: &Common,
) -> Result<Reached, Blind<M::Error>> {
    let reads = common.reads();
    if !reads.iter().all(|read| part.holds(read.read().vgp())) {
        return Err(Blind::Elsewhere);
    }
    let [one, other] = reads.map(|read| neighbors(part, read));
    Ok(match (one?, other?) {
        (Ok(one), Ok(other)) => Ok(Common::among(one, other)),
        (Err(refusal), _) | (_, Err(refusal)) => Err(refusal),
    })
}

/// What `read` finds in `part`.
fn neighbors<M: Keys>(part: &Part<'_, M>, read: Neighbors) -> Result<Reached, Unread<M::Error>> {
    Ok(match part.vertex(&read.read())? {
        Ok(found) => Ok(Neighbors::found(found).ok_or(Unread::Unlike)?),
        Err(refusal) => Err(refusal),
    })
}

/// A walk on its way through a shard, some hops at a time.
///
/// It is taken on for as long as the shard holds every vertex it came to.
/// One that came to others is handed back whole: the vertices reached from
/// here and from elsewhere may be the same, and each is to be gone on from
/// once.
#[derive(Debug)]
pub(super) struct Walking<'a> {
    ahead: slice::Iter<'a, Step>,
    taken: u32,
    reached: Reached,
    /// How often it may go on yet.
    turns: u32,
}

impl<'a> Walking<'a> {
    /// `walk`, all of whose starts are in `part`.
    pub(super) fn begin<M: Keys>(
        part: &Part<'_, M>,
        walk: &'a Walk,
    ) -> Result<Self, Blind<M::Error>> {
        let starts = walk.starts();
        if starts.len() > MOST_LATEST {
            return Err(Blind::Unfit(format!("{} starts of a walk", starts.len())));
        }
        if !part.holds_each(starts) {
            return Err(Blind::Elsewhere);
        }
        Ok(Self {
            ahead: walk.steps().iter(),
            taken: 0,
            reached: Ok(starts.to_vec()),
            turns: TURNS,
        })
    }

    /// Takes it on in `part`, for a turn: a hop at least, if any is left
    /// that the shard can take.
    pub(super) fn go<M: Keys>(&mut self, part: &Part<'_, M>) -> Result<Stage, Unread<M::Error>> {
        let mut left = MOST_AT_ONCE;
        while let Ok(from) = &self.reached
            && is_for(part, from)
            && let Some(step) = self.ahead.next()
        {
            left = left.saturating_sub(from.len());
            let (found, reached) = hop(part, from, *step)?;
            left = left.saturating_sub(found);
            self.reached = reached;
            self.taken = self.taken.saturating_add(1);
            if left == 0 {
                return Ok(self.pause());
            }
        }
        Ok(Stage::Over)
    }

    /// Ends its turn: it is over once it had the last of them.
    const fn pause(&mut self) -> Stage {
        self.turns = self.turns.saturating_sub(1);
        if self.turns == 0 {
            Stage::Over
        } else {
            Stage::Paused
        }
    }

    /// Where it came to.
    pub(super) fn finish(self) -> Walked {
        Walked::new(self.taken, self.reached)
    }
}

/// Whether a walk goes on in `part` from the vertices `from`.
fn is_for<M: Keys>(part: &Part<'_, M>, from: &[GlobalVertexId]) -> bool {
    from.len() <= MOST_LATEST && part.holds_each(from)
}

/// How many edges `step` takes from `from` in `part`, and the vertices they
/// lead to, each once.
fn hop<M: Keys>(
    part: &Part<'_, M>,
    from: &[GlobalVertexId],
    step: Step,
) -> Result<(usize, Reached), Unread<M::Error>> {
    let mut reached = Vec::new();
    for vertex in from {
        match neighbors(part, Neighbors::along(*vertex, step))? {
            Ok(mut found) => reached.append(&mut found),
            Err(refusal) => return Ok((reached.len(), Err(refusal))),
        }
    }
    let found = reached.len();
    reached.sort_unstable();
    reached.dedup();
    Ok((found, Ok(reached)))
}
