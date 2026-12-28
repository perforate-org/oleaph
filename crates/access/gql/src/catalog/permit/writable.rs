//! What someone may change of a graph, by its numbers.
//!
//! - Something is made by a permit to create for each of its labels, and each
//!   of its properties is of one of these.
//! - A property is written by a permit to update for a label that its vertex
//!   or edge carries.
//! - Something goes by a permit to delete for each of its labels.
//!
//! Of what carries no label, only a permit for all of them is.

use std::collections::BTreeSet;
use std::fmt;

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_data::PropertyId;

use super::by_label::{ByLabel, Making, Share, Shown};
use super::rule::{Names, RuleId, Rules};
use super::{Allowed, Right};
use crate::catalog::layout::Layouts;
use crate::catalog::numbers::as_named;

/// What is done to a graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Act {
    /// Something is there that was not, or carries a label that it did not.
    Create,
    /// It has something else for a property.
    Update,
    /// It is gone, or a label off it.
    Delete,
}

impl Act {
    /// How a permit of `right` counts for it.
    const fn share(self, right: &Right) -> Share<'_> {
        match (self, right) {
            (Self::Create, Right::Create(extent)) | (Self::Update, Right::Update(extent)) => {
                Share::Both(extent)
            }
            (Self::Delete, Right::Delete) => Share::There,
            (Self::Create | Self::Update | Self::Delete, _) => Share::Nothing,
        }
    }
}

impl fmt::Display for Act {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::Delete => "delete",
        })
    }
}

/// The labels of something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Carried<'l> {
    /// Those of a vertex.
    Node(&'l [NodeLabel]),
    /// That of an edge.
    Edge(EdgeLabel),
}

/// Of what one act is permitted.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Open {
    nodes: ByLabel<NodeLabel>,
    edges: ByLabel<EdgeLabel>,
}

/// What someone may change of a graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Writable {
    create: Open,
    update: Open,
    delete: Open,
    rules: Rules,
    heard: Heard,
}

/// The names that someone wrote by, of those that no permit says but that they
/// may write by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::catalog) struct Heard {
    pub nodes: BTreeSet<NodeLabel>,
    pub edges: BTreeSet<EdgeLabel>,
    pub properties: BTreeSet<PropertyId>,
}

impl AsRef<Rules> for Writable {
    fn as_ref(&self) -> &Rules {
        &self.rules
    }
}

impl Writable {
    /// What `allowed` lets change of a graph whose vertex labels, edge labels
    /// and properties are called by `names`, and which keeps these as `layouts`
    /// says. They wrote by the names that were `heard`.
    pub(in crate::catalog) fn new(
        (allowed, heard): (&Allowed, Heard),
        names: Names<'_>,
        layouts: impl FnOnce() -> Layouts,
    ) -> Self {
        let mut making = Making::by(names);
        let mut open = |act: Act| {
            let (nodes, edges) = making.both(allowed, |right| act.share(right));
            Open { nodes, edges }
        };
        Self {
            create: open(Act::Create),
            update: open(Act::Update),
            delete: open(Act::Delete),
            rules: making.into_rules(layouts),
            heard,
        }
    }

    const fn open(&self, act: Act) -> &Open {
        match act {
            Act::Create => &self.create,
            Act::Update => &self.update,
            Act::Delete => &self.delete,
        }
    }

    const fn each(&self) -> [&Open; 3] {
        [&self.create, &self.update, &self.delete]
    }

    /// The rules that say whether `act` is permitted of what is `carried`.
    pub(crate) fn rules_of(&self, act: Act, carried: Carried<'_>) -> BTreeSet<RuleId> {
        let open = self.open(act);
        match carried {
            Carried::Node(labels) => {
                let shown = labels.iter().filter_map(|label| open.nodes.get(*label));
                shown.flat_map(Shown::rules).collect()
            }
            Carried::Edge(label) => {
                let shown = open.edges.get(as_named(label)).into_iter();
                shown.flat_map(Shown::rules).collect()
            }
        }
    }

    /// Whether `act` is permitted of something for all the labels that are
    /// `carried`, where the rules `held` hold of it.
    pub(crate) fn permits(&self, act: Act, carried: Carried<'_>, held: &BTreeSet<RuleId>) -> bool {
        let Open { nodes, edges } = self.open(act);
        match carried {
            Carried::Node([]) => nodes.has_all(),
            Carried::Node(labels) => labels.iter().all(|label| nodes.sees(*label, held)),
            Carried::Edge(label) => edges.sees(as_named(label), held),
        }
    }

    /// Whether `act` is permitted of a vertex for any of `labels`, where the
    /// rules `held` hold of it.
    pub(crate) fn permits_any(
        &self,
        act: Act,
        labels: &[NodeLabel],
        held: &BTreeSet<RuleId>,
    ) -> bool {
        let nodes = &self.open(act).nodes;
        nodes.has_all() || labels.iter().any(|label| nodes.sees(*label, held))
    }

    /// Whether it is for `property` of what carries one of these.
    pub(crate) fn permits_for(
        &self,
        act: Act,
        (carried, property): (Carried<'_>, PropertyId),
        held: &BTreeSet<RuleId>,
    ) -> bool {
        let Open { nodes, edges } = self.open(act);
        match carried {
            Carried::Node(labels) => nodes.reads(labels, held, property),
            Carried::Edge(label) => edges.reads(&[as_named(label)], held, property),
        }
    }

    /// Whether giving a vertex `label`, with whatever it has, is permitted
    /// where the rules `held` hold of it.
    pub(crate) fn permits_giving(&self, label: NodeLabel, held: &BTreeSet<RuleId>) -> bool {
        let nodes = &self.create.nodes;
        nodes.sees(label, held) && nodes.reads_all(label, held)
    }

    /// Whether a permit or they name `label`.
    pub(crate) fn names_nodes(&self, label: NodeLabel) -> bool {
        let each = self.each();
        let mut permitted = each.iter();
        self.heard.nodes.contains(&label) || permitted.any(|open| open.nodes.get(label).is_some())
    }

    /// Whether a permit or they name `label`, of edges.
    pub(crate) fn names_edges(&self, label: EdgeLabel) -> bool {
        let label = as_named(label);
        let each = self.each();
        let mut permitted = each.iter();
        self.heard.edges.contains(&label) || permitted.any(|open| open.edges.get(label).is_some())
    }

    /// The properties that permits and they name.
    pub(crate) fn named(&self) -> BTreeSet<PropertyId> {
        let each = self.each().into_iter();
        let named = each.flat_map(|open| open.nodes.named().chain(open.edges.named()));
        named.chain(self.heard.properties.iter().copied()).collect()
    }

    /// Whether some of what carries `label` may be made.
    pub(crate) fn may_make_nodes(&self, label: NodeLabel) -> bool {
        self.create.nodes.may_see(label)
    }

    /// As [`Self::may_make_nodes`], of edges.
    pub(crate) fn may_make_edges(&self, label: EdgeLabel) -> bool {
        self.create.edges.may_see(as_named(label))
    }

    /// Whether some of what carries `label` may have something else under
    /// `property`, or be made with it.
    pub(crate) fn may_write_nodes(&self, label: NodeLabel, property: PropertyId) -> bool {
        let open = [&self.create.nodes, &self.update.nodes];
        open.iter().any(|open| open.may_read(label, property))
    }

    /// As [`Self::may_write_nodes`], of edges.
    pub(crate) fn may_write_edges(&self, label: EdgeLabel, property: PropertyId) -> bool {
        let open = [&self.create.edges, &self.update.edges];
        let label = as_named(label);
        open.iter().any(|open| open.may_read(label, property))
    }
}
