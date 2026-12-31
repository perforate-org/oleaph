//! Where rows are that have some values.
//!
//! That is read off an index of their table, and off nothing that a row which
//! names them keeps: who changes something else of it is not in the way.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::NodeLabel;
use oleaph_codec::Order;
use oleaph_data::Record;
use oleaph_graph::GlobalVertexId;

use crate::catalog::index::by::By;
use crate::catalog::index::readable::Readable;
use crate::catalog::mark::Mark;
use crate::catalog::table::Rows;
use crate::catalog::table::rules::{Breach, Why};
use crate::row::element::Owner;
use crate::run::eval::known::Known;
use crate::run::facts::naming::{Party, Same, Through};
use crate::run::facts::{Facts, Held};
use crate::run::fault::Fault;
use crate::run::graph::{Graph, Page, Paged};
use crate::run::{Broken, lookup, within_bounds};

/// Nothing, unless some of what is `owed` is not there and something names it
/// still.
pub(super) async fn check<G: Graph>(
    known: &mut Known<'_, G>,
    owed: impl IntoIterator<Item = (Through, Party, Same)>,
) -> Result<(), Broken<G::Error>> {
    let mut all = Vec::new();
    for (through, side, same) in owed {
        let reference = known.facts().reference(through);
        if let (Some(reference), Rows::Nodes(label)) = (reference, through.0) {
            all.push((reference.clone(), label, same, (through, side)));
        }
    }
    let there = all.iter();
    let there =
        there.map(|(reference, _, same, _)| Sought::one((reference.to(), reference.key()), same));
    let there = find(known, &there.collect::<Vec<_>>()).await?;
    let missing = all.iter().zip(there).filter(|(_, there)| there.is_empty());
    let missing: Vec<_> = missing.map(|(one, _)| one).collect();
    let naming = missing.iter();
    let naming =
        naming.map(|(reference, label, same, _)| Sought::one((*label, reference.by()), same));
    let naming = find(known, &naming.collect::<Vec<_>>()).await?;
    let mut broken = missing.into_iter().zip(naming);
    let broken = broken.find(|(_, rows)| !rows.is_empty());
    let Some(((reference, _, same, ((rows, place), side)), _)) = broken else {
        return Ok(());
    };
    let (why, by) = match side {
        Party::Naming => (Why::Unmatched(*place), reference.by()),
        Party::Named => (Why::Named(*place), reference.key()),
    };
    let held = same.kept(by).map_err(Fault::from)?;
    Err(Fault::Breach(Breach::new(*rows, why).of(held)).into())
}

/// How many rows are looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Most {
    /// One will do.
    One,
    /// All of them.
    All,
}

/// Rows that are looked for: those of a label that have the same under some
/// properties.
#[derive(Debug, Clone)]
pub(super) struct Sought<'s> {
    label: NodeLabel,
    by: &'s By,
    same: &'s Same,
    most: Most,
}

impl<'s> Sought<'s> {
    /// Any one.
    pub(super) const fn one((label, by): (NodeLabel, &'s By), same: &'s Same) -> Self {
        Self {
            label,
            by,
            same,
            most: Most::One,
        }
    }

    /// Each.
    pub(super) const fn all((label, by): (NodeLabel, &'s By), same: &'s Same) -> Self {
        Self {
            label,
            by,
            same,
            most: Most::All,
        }
    }

    /// Whether what carries `labels` and keeps `record` is one of them.
    fn is(&self, labels: &[NodeLabel], record: &Record) -> Result<bool, Fault> {
        if !labels.contains(&self.label) {
            return Ok(false);
        }
        let same = Same::of(self.by, record)?;
        Ok(same.is_some_and(|same| same.is_as(self.same)))
    }

    /// Where `index` has them, which has them together. As many as `written`
    /// may have been others since.
    fn page(&self, index: &Readable, written: usize) -> Option<Page> {
        let under: BTreeMap<_, _> = self.same.under(self.by).collect();
        let by = index.plain()?;
        let first = by.properties().take(under.len());
        let values = first.map(|property| under.get(&property).copied().cloned());
        let values = values.collect::<Option<Vec<_>>>()?;
        let most = match self.most {
            Most::One => u32::try_from(written.saturating_add(1)).unwrap_or(u32::MAX),
            Most::All => u32::MAX,
        };
        Some(Page {
            partition: Mark::READ,
            stretch: index.shelf(None).alike(&values)?.all()?,
            order: Order::Ascending,
            most,
        })
    }

    /// The rows that are it, each looked at: no index tells of them.
    async fn look<G: Graph>(
        &self,
        known: &mut Known<'_, G>,
    ) -> Result<Vec<GlobalVertexId>, Broken<G::Error>> {
        let all = lookup::vertices(known, Some(self.label)).await?;
        let looked = known.settle(|sight| {
            let mut rows = Vec::new();
            let label = std::slice::from_ref(&self.label);
            for vertex in &all {
                let record = sight.record(Owner::Node(*vertex))?;
                let is_it = record.map_or(Ok(false), |record| self.is(label, record))?;
                rows.extend(is_it.then_some(*vertex));
            }
            Ok(rows)
        });
        looked.await
    }

    /// Those of them that are among `written`, which are what they are now.
    fn among(&self, written: &Written) -> Result<BTreeSet<GlobalVertexId>, Fault> {
        let mut rows = BTreeSet::new();
        for (vertex, held) in written {
            if let Some((labels, record)) = held
                && self.is(labels, record)?
            {
                let _new = rows.insert(*vertex);
            }
        }
        Ok(rows)
    }

    /// An index that has them together, and where; `None` when they are to be
    /// looked for everywhere.
    fn indexed(&self, facts: &Facts, written: usize) -> Option<(Page, Readable)> {
        let index = facts.leading(self.label, self.by)?;
        Some((self.page(&index, written)?, index))
    }
}

/// The vertices that were written, with what each is now if it is there.
type Written = BTreeMap<GlobalVertexId, Option<Held>>;

/// The rows that there are of each of `sought`, now that some were written:
/// all of them, or one at least if there is any where that will do.
pub(super) async fn find<G: Graph>(
    known: &mut Known<'_, G>,
    sought: &[Sought<'_>],
) -> Result<Vec<BTreeSet<GlobalVertexId>>, Broken<G::Error>> {
    if sought.is_empty() {
        return Ok(Vec::new());
    }
    let written: Written = known.facts().written().collect();
    let mut found = Vec::new();
    let mut asked = Vec::new();
    let mut everywhere = Vec::new();
    for (nth, one) in sought.iter().enumerate() {
        let rows = one.among(&written)?;
        let is_done = one.most == Most::One && !rows.is_empty();
        found.push(rows);
        if !is_done {
            match one.indexed(known.facts(), written.len()) {
                Some((page, index)) => asked.push((page, (nth, one, index))),
                None => everywhere.push((nth, one)),
            }
        }
    }
    let (pages, asked): (Vec<_>, Vec<_>) = asked.into_iter().unzip();
    let mut more = Vec::new();
    if !pages.is_empty() {
        let (graph, _) = known.parts();
        let read = graph.paged(&pages).await.map_err(Broken::Unread)?;
        for ((nth, one, index), Paged { mark, entries }) in asked.into_iter().zip(read) {
            if known.facts_mut().trusts(&index, mark) {
                let entries = within_bounds(entries)?;
                let mut told: Vec<_> = index.vertices(&entries).collect();
                told.retain(|vertex| !written.contains_key(vertex));
                more.push((nth, told));
            } else {
                everywhere.push((nth, one));
            }
        }
    }
    for (nth, one) in everywhere {
        more.push((nth, one.look(known).await?));
    }
    for (nth, rows) in more {
        if let Some(found) = found.get_mut(nth) {
            found.extend(rows);
        }
    }
    Ok(found)
}
