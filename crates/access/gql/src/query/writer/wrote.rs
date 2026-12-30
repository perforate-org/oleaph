//! What someone did to the vertices and edges of what they see.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::NodeLabel;
use oleaph_data::{PropertyId, Record};
use oleaph_graph::GlobalVertexId;

use crate::catalog::Catalog;
use crate::catalog::table::{Column, Rows};
use crate::row::element::Owner;
use crate::run::facts::deeds::{Asked, Deed};

/// Whether something was there before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Origin {
    /// It was.
    #[default]
    There,
    /// It was not.
    Made,
}

/// What becomes of something.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Fate {
    /// It stays.
    #[default]
    Stays,
    /// It goes.
    Goes,
    /// It goes as an end of it does.
    GoesAlong,
}

/// What was done to a vertex or an edge.
#[derive(Debug, Clone, Default)]
pub(super) struct Touched {
    pub origin: Origin,
    pub fate: Fate,
    /// The labels that it has in the end for what was done.
    pub given: BTreeSet<NodeLabel>,
    /// Those that it does not have.
    pub without: BTreeSet<NodeLabel>,
    /// Those that were taken off it, though it may have got them back.
    pub taken: BTreeSet<NodeLabel>,
    /// The properties that were written, but for what it has by default.
    pub said: BTreeSet<PropertyId>,
    /// Those among them that were only taken away with a label, being columns of
    /// its table.
    pub dropped: BTreeSet<PropertyId>,
}

impl Touched {
    fn made(
        labels: BTreeSet<NodeLabel>,
        (record, presets): (&Record, &BTreeSet<PropertyId>),
    ) -> Self {
        let said = record.iter().map(|(property, _)| property);
        Self {
            origin: Origin::Made,
            given: labels,
            said: said.filter(|one| !presets.contains(one)).collect(),
            ..Self::default()
        }
    }

    fn add(&mut self, asked: &Asked, catalog: &Catalog) {
        self.taken.extend(&asked.taken);
        for label in &asked.taken {
            let _was = self.given.remove(label);
            let _new = self.without.insert(*label);
        }
        for label in &asked.given {
            let _was = self.without.remove(label);
            let _new = self.given.insert(*label);
        }
        self.said.extend(asked.properties.keys());
        let taken = asked.taken.iter();
        let tables = taken.filter_map(|label| catalog.table(Rows::Nodes(*label)));
        let columns: BTreeSet<_> = tables
            .flat_map(|table| table.columns().iter().map(Column::property))
            .collect();
        for (property, is) in &asked.properties {
            if is.is_none() && columns.contains(property) {
                let _new = self.dropped.insert(*property);
            } else {
                let _was = self.dropped.remove(property);
            }
        }
    }

    /// The properties that are for a permit of their own to be written.
    pub(super) fn written(&self) -> impl Iterator<Item = PropertyId> {
        self.said.difference(&self.dropped).copied()
    }

    /// The labels that it has in the end, if it had `before`.
    pub(super) fn labels(&self, before: &[NodeLabel]) -> Vec<NodeLabel> {
        let before = before.iter().copied();
        let stay = before.filter(|label| !self.without.contains(label));
        let labels: BTreeSet<_> = stay.chain(self.given.iter().copied()).collect();
        labels.into_iter().collect()
    }
}

/// All that was done, by what it was done to.
#[derive(Debug, Default)]
pub(super) struct Wrote(BTreeMap<Owner, Touched>);

impl Wrote {
    /// What `deeds` come to, which know of the tables in `catalog`.
    pub(super) fn of(deeds: &[Deed], catalog: &Catalog) -> Self {
        let mut wrote = Self::default();
        for deed in deeds {
            wrote.add(deed, catalog);
        }
        wrote
    }

    fn add(&mut self, deed: &Deed, catalog: &Catalog) {
        let all = &mut self.0;
        match deed {
            Deed::Node {
                vertex,
                labels,
                record,
                presets,
                ..
            } => {
                let made = Touched::made(labels.iter().copied().collect(), (record, presets));
                let _none = all.insert(Owner::Node(*vertex), made);
            }
            Deed::Edge {
                edge,
                record,
                presets,
                ..
            } => {
                let made = Touched::made(BTreeSet::new(), (record, presets));
                let _none = all.insert(Owner::Edge(*edge), made);
            }
            Deed::Rewrite(rewritten) => {
                for (owner, asked) in rewritten {
                    all.entry(*owner).or_default().add(asked, catalog);
                }
            }
            Deed::Delete { vertices, edges } => {
                for vertex in vertices {
                    all.entry(Owner::Node(*vertex)).or_default().fate = Fate::Goes;
                }
                for edge in edges {
                    let mut ends = [edge.from(), edge.to()].into_iter();
                    let end = ends.find(|end| vertices.contains(end));
                    let touched = all.entry(Owner::Edge(*edge)).or_default();
                    touched.fate = end.map_or(Fate::Goes, |_| Fate::GoesAlong);
                }
            }
        }
    }

    /// The vertices among it that were there before.
    pub(super) fn old_vertices(&self) -> impl Iterator<Item = GlobalVertexId> {
        let old = self.0.iter();
        let old = old.filter(|(_, touched)| touched.origin == Origin::There);
        old.filter_map(|(owner, _)| owner.vertex())
    }

    /// Each, but for what was made only to go again.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Owner, &Touched)> {
        let all = self.0.iter().map(|(owner, touched)| (*owner, touched));
        all.filter(|(_, touched)| touched.origin == Origin::There || touched.fate == Fate::Stays)
    }
}
