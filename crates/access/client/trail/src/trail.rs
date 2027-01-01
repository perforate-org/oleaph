//! A first copy of a space, which is made while others change it.
//!
//! No shard shows the past for as long as it takes to read all of a large space.
//! So the copy is read a part at a time, each as of the moment up to which a
//! [`Follower`] told of every change. A change of what was read already is told
//! as it comes; one of what is yet to be read is not, as that is read with it.
//! `DBLog` (arXiv 2010.12597) reads a part between two marks that it writes to
//! the log for the same end; a read as of a moment needs none.

use std::collections::BTreeSet;

use lara_graph::{Direction, EdgeLabel};
use oleaph_client::{Error as Unread, Shards};
use oleaph_feed::Act;
use oleaph_gql::Bond;
use oleaph_graph::{
    Deed, EdgesDirected, Ends, GlobalVertexId, Incident, Neighbors, NodeLabels, PropertiesOf,
    Refusal, Roster, Row, Vgp,
};
use oleaph_storage::{Deadline, End, Lifetime, Span, group};

use super::follower::{Error, Follower, Moment};

/// How many keys, or how many vertices of each shard, are read at once.
const MOST: u32 = if cfg!(test) { 3 } else { 256 };

/// Tells what a space holds, unless whoever listens has that, and what changes.
#[derive(Debug)]
pub struct Trail<S> {
    follower: Follower<S>,
    ahead: Ahead,
}

/// What is known by what a [`Trail`] told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Known {
    /// Some of what the space holds.
    Some,
    /// All of it.
    All,
}

/// What is yet to be read: this, and what comes after it here. An edge wants
/// both its ends, so the edges come last.
#[derive(Debug, Clone)]
enum Ahead {
    /// What the labels and the properties are called.
    Names,
    /// What programs keep in these keys.
    Keys(Span),
    /// The vertices that these find.
    Nodes(Vec<Roster>),
    /// The edges that leave those that these find.
    Edges(Vec<Roster>),
    Nothing,
}

impl Ahead {
    /// Whether what `act` changed is yet to be read.
    fn holds(&self, act: &Act) -> bool {
        match act {
            Act::Put { key, .. } | Act::Removed(key) => self.holds_key(key),
            Act::Graph(Deed::Changed(row)) => self.holds_node(row.vertex),
            Act::Graph(Deed::Gone(vertex)) => self.holds_node(*vertex),
            Act::Graph(Deed::Linked(ends, _) | Deed::Unlinked(ends, _)) => {
                self.holds_edges(ends.from())
            }
            Act::Graph(_) | _ => false,
        }
    }

    fn holds_key(&self, key: &[u8]) -> bool {
        if let Some((from, _)) = group::recorded_edge(key) {
            self.holds_edges(from)
        } else if let Some(vertex) = group::recorded(key) {
            self.holds_node(vertex)
        } else {
            match self {
                Self::Names => true,
                Self::Keys(span) => span.contains(key),
                Self::Nodes(_) | Self::Edges(_) | Self::Nothing => false,
            }
        }
    }

    fn holds_node(&self, vertex: GlobalVertexId) -> bool {
        match self {
            Self::Names | Self::Keys(_) => true,
            Self::Nodes(rosters) => rosters.iter().any(|roster| roster.spans(vertex)),
            Self::Edges(_) | Self::Nothing => false,
        }
    }

    fn holds_edges(&self, from: GlobalVertexId) -> bool {
        match self {
            Self::Names | Self::Keys(_) | Self::Nodes(_) => true,
            Self::Edges(rosters) => rosters.iter().any(|roster| roster.spans(from)),
            Self::Nothing => false,
        }
    }
}

/// All the vertices of a space.
fn everyone() -> Vec<Roster> {
    vec![Roster::new(None, group::roster(None).partitions(), MOST)]
}

/// The keys that programs may use: those before the ones beside the graph, past
/// which are only those of indexes.
fn keys() -> Option<Span> {
    Span::new(Vec::new(), End::Before(group::beside(Vgp::FIRST).to_vec()))
}

impl<S: Shards + Sync> Trail<S> {
    /// All that the space has which `follower` follows, from the moment that it
    /// told up to: a recent one, that every shard still shows.
    #[must_use]
    pub const fn of_all(follower: Follower<S>) -> Self {
        Self {
            follower,
            ahead: Ahead::Names,
        }
    }

    /// What `follower` tells, for whoever knows what the space held before.
    #[must_use]
    pub const fn on(follower: Follower<S>) -> Self {
        Self {
            follower,
            ahead: Ahead::Nothing,
        }
    }

    /// How much is known by what it told.
    #[must_use]
    pub const fn known(&self) -> Known {
        match self.ahead {
            Ahead::Nothing => Known::All,
            Ahead::Names | Ahead::Keys(_) | Ahead::Nodes(_) | Ahead::Edges(_) => Known::Some,
        }
    }

    /// The moment as of which it told. Once all is known, another may go on from
    /// there.
    #[must_use]
    pub const fn told(&self) -> Deadline {
        self.follower.told()
    }

    /// Some more of what the space holds, and what changed up to `until` of what
    /// was told before, in an order to do it in.
    ///
    /// # Errors
    ///
    /// When a shard does not tell, or shows no moment as recent. Nothing is lost
    /// by asking again, unless the changes are [forgotten](Error::Forgotten).
    pub async fn next(&mut self, until: Deadline) -> Result<Vec<Moment>, Error> {
        let mut moments = self.follower.next(until).await?;
        for moment in &mut moments {
            moment.acts.retain(|act| !self.ahead.holds(act));
        }
        moments.retain(|moment| !moment.acts.is_empty());
        match self.part().await {
            Ok((acts, ahead)) => {
                self.ahead = ahead;
                if !acts.is_empty() {
                    let at = self.follower.told();
                    moments.push(Moment { at, acts });
                }
            }
            Err(error) if moments.is_empty() => return Err(error),
            // It is read the next time: what changed is not to be lost.
            Err(_) => {}
        }
        Ok(moments)
    }

    /// The next part, as changes that make it, and what is left after it.
    async fn part(&self) -> Result<(Vec<Act>, Ahead), Error> {
        match &self.ahead {
            Ahead::Names => {
                let next = keys().map_or_else(|| Ahead::Nodes(everyone()), Ahead::Keys);
                Ok((self.records([group::catalog()]).await?, next))
            }
            Ahead::Keys(span) => self.keys(span).await,
            Ahead::Nodes(rosters) => {
                let (vertices, rest) = self.page(rosters).await?;
                let next = if rest.is_empty() {
                    Ahead::Edges(everyone())
                } else {
                    Ahead::Nodes(rest)
                };
                Ok((self.nodes(&vertices).await?, next))
            }
            Ahead::Edges(rosters) => {
                let (vertices, rest) = self.page(rosters).await?;
                let next = if rest.is_empty() {
                    Ahead::Nothing
                } else {
                    Ahead::Edges(rest)
                };
                Ok((self.edges(&vertices).await?, next))
            }
            Ahead::Nothing => Ok((Vec::new(), Ahead::Nothing)),
        }
    }

    /// The first of what programs keep in `span`.
    async fn keys(&self, span: &Span) -> Result<(Vec<Act>, Ahead), Error> {
        let snapshot = self.follower.snapshot();
        let held = snapshot.entries(span.clone(), MOST).await?;
        let is_full = u32::try_from(held.len()).map_or(true, |found| found >= MOST);
        let rest = held.last().filter(|_| is_full).and_then(|(last, _)| {
            let mut next = last.clone();
            next.push(0);
            Span::new(next, span.end().clone())
        });
        let next = rest.map_or_else(|| Ahead::Nodes(everyone()), Ahead::Keys);
        let mut held = held;
        held.retain(|(key, _)| !group::is_own(key));
        let lifetimes = snapshot.lifetimes(held.iter().map(|(key, _)| key.clone()));
        let lifetimes = lifetimes.await?;
        let puts = held.into_iter().zip(lifetimes);
        let puts = puts.filter_map(|((key, value), lifetime)| {
            Some(Act::Put {
                key,
                value,
                lifetime: lifetime?,
            })
        });
        Ok((puts.collect(), next))
    }

    /// The next vertices that `rosters` find, and what finds the others.
    async fn page(&self, rosters: &[Roster]) -> Result<(Vec<GlobalVertexId>, Vec<Roster>), Error> {
        let (pages, rest) = self.follower.snapshot().page(rosters).await?;
        let vertices = pages.into_iter().flat_map(|(_, page)| page);
        Ok((vertices.collect(), rest))
    }

    /// `vertices`, with all that they have but their edges.
    async fn nodes(&self, vertices: &[GlobalVertexId]) -> Result<Vec<Act>, Error> {
        let snapshot = self.follower.snapshot();
        let of = vertices.iter().copied();
        let labels_of: Vec<_> = of.clone().map(NodeLabels::new).collect();
        let values_of: Vec<_> = of.clone().map(PropertiesOf::new).collect();
        let labeled = snapshot.read(&labels_of).await?;
        let valued = snapshot.read(&values_of).await?;
        let mut acts = self.records(of.clone().map(group::record)).await?;
        for (vertex, (labels, values)) in of.zip(labeled.into_iter().zip(valued)) {
            let row = Row::new(vertex, found(labels)?, found(values)?);
            acts.push(Act::Graph(Deed::Changed(Box::new(row))));
        }
        Ok(acts)
    }

    /// The edges that leave `vertices`, with all that they have.
    async fn edges(&self, vertices: &[GlobalVertexId]) -> Result<Vec<Act>, Error> {
        let snapshot = self.follower.snapshot();
        let every = vertices
            .iter()
            .map(|vertex| Incident::new(*vertex, u32::MAX));
        let every: Vec<_> = every.collect();
        let mut sides: BTreeSet<(GlobalVertexId, EdgeLabel)> = BTreeSet::new();
        for (vertex, edges) in vertices.iter().zip(snapshot.read(&every).await?) {
            let edges = found(edges)?.into_iter();
            let leaving = edges.filter(|ends| ends.from() == *vertex);
            sides.extend(leaving.map(|ends| (*vertex, ends.label())));
        }
        let along = sides.iter().map(|(vertex, label)| {
            EdgesDirected::new(Neighbors::new(*vertex, *label, Direction::Outgoing))
        });
        let along: Vec<_> = along.collect();
        let (mut linked, mut numbers) = (Vec::new(), Vec::new());
        for ((from, label), edges) in sides.iter().zip(snapshot.read(&along).await?) {
            for (to, value) in found(edges)? {
                let ends = Ends::new(*from, *label, to);
                numbers.extend(match Bond::of(ends, value) {
                    Bond::Numbered(edge) => Some(group::edge_record(*from, edge.number)),
                    Bond::Bare(_) | Bond::Packed(..) | Bond::Valued(..) => None,
                });
                linked.push(Act::Graph(Deed::Linked(ends, value)));
            }
        }
        let mut acts = self.records(numbers).await?;
        acts.append(&mut linked);
        Ok(acts)
    }

    /// What `keys` beside the graph hold, of those that hold something.
    async fn records(
        &self,
        keys: impl IntoIterator<Item = Vec<u8>> + Send,
    ) -> Result<Vec<Act>, Error> {
        let keys: Vec<_> = keys.into_iter().collect();
        let held = self.follower.snapshot().values(keys.clone()).await?;
        let puts = keys.into_iter().zip(held).filter_map(|(key, value)| {
            Some(Act::Put {
                key,
                value: value?,
                lifetime: Lifetime::Lasting,
            })
        });
        Ok(puts.collect())
    }
}

/// What a read of the graph `found`, which it does as the vertex was there at
/// the moment.
fn found<T>(found: Result<T, Refusal>) -> Result<T, Error> {
    found.map_err(|refusal| Unread::Failed(refusal.to_string()).into())
}

#[cfg(test)]
mod tests;
