//! Doing to a graph what a query did to the part of it that someone sees.
//!
//! What was seen says nothing of the rest: a vertex that goes takes the edges
//! with it that nobody saw, and what has a default that nobody saw gets it.

use std::collections::{BTreeMap, BTreeSet};
use std::vec;

use futures_util::future::try_join_all;
use lara_graph::NodeLabel;
use leaph_gql::Value;
use oleaph_data::{PropertyId, Record};

use super::{Assigned, Doomed, Rewriting, Triggers, kept, minted, recorded};
use crate::catalog::index::entry::Seen;
use crate::catalog::permit::writable::Act;
use crate::catalog::table::Rows;
use crate::catalog::table::preset::{Giving, Mint};
use crate::plan::lower::Filler;
use crate::row::element::Owner;
use crate::run::Broken;
use crate::run::change::reckon::{Added, Reckoner};
use crate::run::eval::known::Known;
use crate::run::eval::{Sight, constant};
use crate::run::facts::Facts;
use crate::run::facts::deeds::{Asked, Deed};
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// The defaults of columns that whoever did it all did not see.
pub(crate) type Unseen = BTreeMap<Rows, Vec<(PropertyId, Filler)>>;

/// Does `deeds` to the graph `known`, whose vertices and edges that were added
/// before are those that the one they were done to had.
pub(crate) async fn replay<G: Graph>(
    known: &mut Known<'_, G>,
    deeds: &[Deed],
    unseen: &Unseen,
) -> Result<(), Broken<G::Error>> {
    let mut stock = Stock::of(known, deeds, unseen).await?;
    for deed in deeds {
        match deed {
            Deed::Node {
                vertex,
                labels,
                record,
                presets,
                near,
            } => {
                let tables = labels.iter().copied().map(Rows::Nodes);
                let said =
                    |property| record.get(property).is_some() && !presets.contains(&property);
                let record = with(record, stock.fill(tables, said)?)?;
                let record = added(known.facts(), Seen::Node(labels, &record))?;
                let near = near.iter().copied();
                let added = known.facts_mut().add_vertex(labels.clone(), record, near);
                if added != Some(*vertex) {
                    return Err(Broken::Lost);
                }
                known
                    .facts_mut()
                    .witness(Owner::Node(*vertex), BTreeMap::new(), &BTreeSet::new());
            }
            Deed::Edge {
                edge,
                record,
                presets,
                value,
            } => {
                let said =
                    |property| record.get(property).is_some() && !presets.contains(&property);
                let tables = std::iter::once(Rows::Edges(edge.label()));
                let record = with(record, stock.fill(tables, said)?)?;
                let record = added(known.facts(), Seen::Edge(edge.label(), &record))?;
                let facts = known.facts_mut();
                if facts.add_edge(edge.ends(), record, *value) != *edge {
                    return Err(Broken::Lost);
                }
                facts.witness(Owner::Edge(*edge), BTreeMap::new(), &BTreeSet::new());
            }
            Deed::Rewrite(all) => rewrite(known, all, &mut stock).await?,
            Deed::Delete { vertices, edges } => {
                let doomed = Doomed::these(vertices.clone(), edges.clone());
                if !doomed.delete(known, Triggers::Fire).await?.is_empty() {
                    return Err(Fault::Unwitting.into());
                }
            }
        }
    }
    Ok(())
}

/// What is kept where `seen` is added. Whoever did that would have been told of a trigger
/// that they see and that leaves it out.
fn added(facts: &Facts, seen: Seen<'_>) -> Result<Record, Fault> {
    let added = Reckoner::default().added(&Sight::new(facts), seen)?;
    let Added { asked, kept } = added.ok_or(Fault::Unwitting)?;
    Ok(kept.unwrap_or(asked))
}

/// `record`, and what `fill` has where it has nothing.
fn with(record: &Record, fill: Assigned) -> Result<Record, Fault> {
    if fill.is_empty() {
        return Ok(record.clone());
    }
    let held = record.iter();
    let held = held.map(|(property, value)| (property, Some(value.to_vec())));
    recorded(fill.into_iter().chain(held).collect())
}

/// Writes `all` of vertices and edges, all at once.
async fn rewrite<G: Graph>(
    known: &mut Known<'_, G>,
    all: &[(Owner, Asked)],
    stock: &mut Stock<'_>,
) -> Result<(), Broken<G::Error>> {
    let mut fills = Vec::with_capacity(all.len());
    for (_, asked) in all {
        let tables = asked.given.iter().copied().map(Rows::Nodes);
        let mut fill = stock.fill(tables, |property| asked.properties.contains_key(&property))?;
        fill.extend(asked.presets.clone());
        fills.push(fill);
    }
    let outcomes = known.settle(|sight| {
        let reckoner = Reckoner::default();
        let outcomes = all.iter().zip(&fills).map(|((owner, asked), fill)| {
            let rewriting = Rewriting {
                properties: asked.properties.clone(),
                given: asked.given.clone(),
                taken: asked.taken.clone(),
                fill: fill.clone(),
                ..Rewriting::default()
            };
            rewriting.outcome((sight, &reckoner), *owner)
        });
        outcomes.collect::<Result<Vec<_>, _>>()
    });
    for outcome in outcomes.await? {
        outcome.ok_or(Fault::Unwitting)?.write(known.facts_mut());
    }
    Ok(())
}

/// The defaults that nobody saw, and what was made for them.
struct Stock<'u> {
    unseen: &'u Unseen,
    made: BTreeMap<Mint, vec::IntoIter<Value>>,
}

impl<'u> Stock<'u> {
    /// Enough of them for `deeds`.
    async fn of<G: Graph>(
        known: &Known<'_, G>,
        deeds: &[Deed],
        unseen: &'u Unseen,
    ) -> Result<Self, Broken<G::Error>> {
        let mut counts: BTreeMap<Mint, usize> = BTreeMap::new();
        if !unseen.is_empty() {
            let fillers = deeds.iter().flat_map(entered);
            let fillers = fillers.filter_map(|rows| unseen.get(&rows)).flatten();
            for mint in fillers.filter_map(|(_, filler)| filler.mint()) {
                let count = counts.entry(mint).or_default();
                *count = count.saturating_add(1);
            }
        }
        let (graph, _) = known.parts();
        let made = counts.into_iter().map(|(mint, count)| async move {
            let made = minted(graph, mint, count).await?;
            Ok::<_, Broken<G::Error>>((mint, made.into_iter()))
        });
        let made = try_join_all(made).await?.into_iter().collect();
        Ok(Self { unseen, made })
    }

    /// What something new in `tables` has by default that nobody saw, but for
    /// what is `said` of it.
    fn fill(
        &mut self,
        tables: impl Iterator<Item = Rows>,
        said: impl Fn(PropertyId) -> bool,
    ) -> Result<Assigned, Fault> {
        let mut fill = Assigned::new();
        for (property, filler) in tables.filter_map(|rows| self.unseen.get(&rows)).flatten() {
            let is_said = said(*property);
            let is_given = matches!(filler, Filler::Mint(_, Giving::Refused) | Filler::Computed);
            if is_said && is_given {
                return Err(Fault::Forbidden(Act::Create));
            }
            if is_said {
                continue;
            }
            let value = match filler {
                Filler::Value(value) => constant(value)?,
                // It is made of what the rest is.
                Filler::Computed => continue,
                Filler::Mint(mint, _) => {
                    let made = self.made.get_mut(mint).and_then(Iterator::next);
                    made.ok_or(Fault::NotKept)?
                }
            };
            let _first = fill.entry(*property).or_insert(kept(&value)?);
        }
        Ok(fill)
    }
}

/// The tables that something enters by `deed`, each as often as something does.
fn entered(deed: &Deed) -> Vec<Rows> {
    let nodes = |labels: &BTreeSet<NodeLabel>| -> Vec<_> {
        let labels = labels.iter().copied();
        labels.map(Rows::Nodes).collect()
    };
    match deed {
        Deed::Node { labels, .. } => labels.iter().copied().map(Rows::Nodes).collect(),
        Deed::Edge { edge, .. } => vec![Rows::Edges(edge.label())],
        Deed::Rewrite(all) => all
            .iter()
            .flat_map(|(_, asked)| nodes(&asked.given))
            .collect(),
        Deed::Delete { .. } => Vec::new(),
    }
}
