//! Vertices that are linked to much of what a search found.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_fuse::{ROUNDS, Scored, Spread};
use oleaph_graph::GlobalVertexId;

use super::question::Question;
use crate::plan::looking::Onward;
use crate::run::Broken;
use crate::run::eval::known::Known;
use crate::run::graph::Graph;

/// About how much is kept of each vertex that is reached beside what it is itself: how well it
/// was found, what it holds and how far it is.
const SPOT: usize = 128;

/// What is found for each question, the best first.
type Best = Vec<Scored<GlobalVertexId>>;

/// What is known of the links of each of `spreads` once it may go on, all of them read at once:
/// how many there are.
async fn learn<G: Graph>(
    known: &Known<'_, G>,
    spreads: &mut [Spread<GlobalVertexId>],
) -> Result<usize, Broken<G::Error>> {
    let mut asks: BTreeMap<GlobalVertexId, u32> = BTreeMap::new();
    let mut askers = Vec::new();
    for (at, spread) in spreads.iter().enumerate() {
        for (vertex, most) in spread.asks() {
            let asked = asks.entry(*vertex).or_default();
            *asked = most.max(*asked);
            askers.push((at, *vertex));
        }
    }
    if asks.is_empty() {
        return Ok(0);
    }
    let (graph, facts) = known.parts();
    let links = facts.linked(graph, &asks).await?;
    let mut told = 0_usize;
    for (at, vertex) in askers {
        if let Some(spread) = spreads.get_mut(at)
            && let (Some(asked), Some(links)) = (asks.get(&vertex), links.get(&vertex))
        {
            told = told.saturating_add(links.len());
            spread.tell(&vertex, *asked, links.clone());
        }
    }
    Ok(told)
}

/// What is linked to much of what each of `questions` `found`, as `onward` asks for it.
pub(super) async fn linked<G: Graph>(
    known: &mut Known<'_, G>,
    onward: &Onward,
    (questions, found): (&[Option<Question>], Vec<Best>),
) -> Result<Vec<Best>, Broken<G::Error>> {
    let Some(label) = onward.label else {
        return Ok(vec![Best::new(); found.len()]);
    };
    let spreads = found.iter().map(|best| Spread::of(best, onward.reach));
    let mut spreads: Vec<_> = spreads.collect();
    let mut held = known.facts().take(0)?;
    let mut told = 0_usize;
    for _ in 0..ROUNDS {
        told = told.saturating_add(learn(known, &mut spreads).await?);
        for spread in &mut spreads {
            spread.pass();
        }
        let reached = spreads.iter().map(|spread| spread.reached().count());
        let reached = reached.fold(0, usize::saturating_add);
        let links = told.saturating_mul(size_of::<GlobalVertexId>());
        held.hold(links.saturating_add(reached.saturating_mul(SPOT)))?;
    }
    let reached: BTreeSet<_> = spreads.iter().flat_map(Spread::reached).copied().collect();
    let fitting = known.settle(|sight| {
        let fitting = reached.iter().map(|vertex| {
            let fits = sight.has(*vertex) && sight.labels(*vertex)?.contains(&label);
            Ok(fits.then_some(*vertex))
        });
        fitting.collect::<Result<Vec<_>, _>>()
    });
    let fitting: BTreeSet<_> = fitting.await?.into_iter().flatten().collect();
    let each = questions.iter().zip(spreads).map(|(question, spread)| {
        let Some(question) = question else {
            return Best::new();
        };
        let (pulls, most) = question.onward();
        spread.ranked(|vertex| fitting.contains(vertex), pulls, most)
    });
    Ok(each.collect())
}
