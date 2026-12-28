//! What is in a part of the graph.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;

use lara_graph::{EdgeLabel, NodeLabel, Property, Value};
use oleaph_data::NodeId;

use super::told::{bits, property_value};
use crate::__bindings::oleaph::db::graph as host;
use crate::error::{Error, Refusal};

/// What is to be so of what a node has under a property.
struct Condition {
    property: u16,
    holds: Holds,
}

/// Whether it is so of what is there.
type Holds = Box<dyn Fn(Option<&host::Value>) -> Result<bool, Error>>;

impl Condition {
    /// Those of `nodes` of which it is so, by what each has `under` a property.
    fn keep(&self, nodes: Vec<u64>, under: &Under<'_>) -> Result<Vec<u64>, Error> {
        if nodes.is_empty() {
            return Ok(nodes);
        }
        let values = under(&nodes, self.property)?;
        let mut kept = Vec::new();
        for (node, value) in nodes.into_iter().zip(&values) {
            if (self.holds)(value.as_ref())? {
                kept.push(node);
            }
        }
        Ok(kept)
    }
}

impl fmt::Debug for Condition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Condition({})", self.property)
    }
}

/// Which nodes and edges are in a part of the graph: those of the labels that
/// it was given, or all of them while it was given none.
///
/// ```ignore
/// let grown = SubGraph::default()
///     .nodes_where(PLAYER, LEVEL, |level| level >= 10)
///     .edges(FRIEND);
/// query.graph().sub_graph(grown).neighbors(player, FRIEND)?;
/// ```
///
/// An edge is in it only if both of its ends are. To choose by what edges
/// carry, look at that in [`Graph::edges_directed`](crate::Graph::edges_directed).
#[derive(Debug, Default)]
pub struct SubGraph {
    nodes: BTreeMap<u16, Vec<Condition>>,
    edges: BTreeSet<u16>,
}

impl SubGraph {
    /// It with the nodes of `label`.
    #[must_use]
    pub fn nodes(mut self, label: NodeLabel) -> Self {
        let _conditions = self.nodes.entry(label.id()).or_default();
        self
    }

    /// It with the nodes of `label` that have something under `property` of
    /// which `holds` is true, and all else that was asked of that label.
    #[must_use]
    pub fn nodes_where<V: Value>(
        mut self,
        label: NodeLabel,
        property: Property<V>,
        holds: impl Fn(V) -> bool + 'static,
    ) -> Self {
        let holds =
            move |value: Option<&host::Value>| Ok(property_value(value)?.is_some_and(&holds));
        self.nodes.entry(label.id()).or_default().push(Condition {
            property: property.id(),
            holds: Box::new(holds),
        });
        self
    }

    /// It with the edges of `label`.
    #[must_use]
    pub fn edges<V>(mut self, label: EdgeLabel<V>) -> Self {
        let _new = self.edges.insert(label.id());
        self
    }

    /// Those of `carried` that are in it, with the labels they are in it for.
    /// `under` tells what each of some nodes has under a property.
    fn narrow(&self, carried: Carried, under: &Under<'_>) -> Result<Carried, Error> {
        if self.nodes.is_empty() {
            return Ok(carried);
        }
        let mut within = Carried::new();
        for (label, conditions) in &self.nodes {
            let of = carried.iter().filter(|(_, labels)| labels.contains(label));
            let of = of.map(|(node, _)| *node).collect();
            let mut conditions = conditions.iter();
            let of = conditions.try_fold(of, |of, condition| condition.keep(of, under))?;
            for node in of {
                let _new = within.entry(node).or_default().insert(*label);
            }
        }
        Ok(within)
    }
}

/// Nodes, by the integers the host knows them as, with their labels.
type Carried = BTreeMap<u64, BTreeSet<u16>>;

/// What each of some nodes has under a property.
type Under<'u> = dyn Fn(&[u64], u16) -> Result<Vec<Option<host::Value>>, Error> + 'u;

/// A node as it is to be.
pub(super) enum After<'a> {
    /// With this under a property, or nothing.
    Property(u16, Option<&'a host::Value>),
    /// With a label.
    Labeled(u16),
    /// Without it.
    Unlabeled(u16),
}

/// What is in each of some parts of the graph.
#[derive(Debug, Clone, Default)]
pub(super) struct Within(Vec<Rc<SubGraph>>);

impl Within {
    pub(super) const fn all() -> Self {
        Self(Vec::new())
    }

    /// What is in `part` as well.
    pub(super) fn and(&self, part: SubGraph) -> Self {
        let mut parts = self.0.clone();
        parts.push(Rc::new(part));
        Self(parts)
    }

    pub(super) fn has_all_nodes(&self) -> bool {
        self.0.iter().all(|part| part.nodes.is_empty())
    }

    /// Whether edges of `label` are in it, if their ends are.
    pub(super) fn has_edges<V>(&self, label: EdgeLabel<V>) -> bool {
        let mut parts = self.0.iter();
        parts.all(|part| part.edges.is_empty() || part.edges.contains(&label.id()))
    }

    fn narrow(&self, carried: Carried, under: &Under<'_>) -> Result<Carried, Error> {
        let mut parts = self.0.iter();
        parts.try_fold(carried, |carried, part| part.narrow(carried, under))
    }

    /// The labels that each of `nodes` that is in it is in it for: all of its
    /// labels, where it has all nodes.
    fn labels_of(&self, nodes: &BTreeSet<u64>) -> Result<Carried, Error> {
        let nodes: Vec<_> = nodes.iter().copied().collect();
        let labels = host::node_labels_each(&nodes).map_err(Refusal::from)?;
        let labels = labels.into_iter().map(BTreeSet::from_iter);
        self.narrow(nodes.into_iter().zip(labels).collect(), &there)
    }

    /// The labels that `node` is in it for.
    ///
    /// # Errors
    ///
    /// [`Refusal::Missing`] when it is not.
    pub(super) fn labels(&self, node: NodeId) -> Result<Vec<NodeLabel>, Error> {
        let mut held = self.labels_of(&BTreeSet::from([bits(node)]))?;
        let labels = held.remove(&bits(node)).ok_or(Refusal::Missing)?;
        Ok(labels.into_iter().map(NodeLabel::new).collect())
    }

    /// Those of `nodes` that are in it, in their order.
    pub(super) fn retain<T>(
        &self,
        nodes: &mut [Vec<T>],
        of: impl Fn(&T) -> u64,
    ) -> Result<(), Error> {
        if self.has_all_nodes() {
            return Ok(());
        }
        let every = nodes.iter().flatten().map(&of).collect();
        let held = self.labels_of(&every)?;
        for each in nodes {
            each.retain(|one| held.contains_key(&of(one)));
        }
        Ok(())
    }

    /// Nothing, unless one of `nodes` is not in it.
    ///
    /// # Errors
    ///
    /// [`Refusal::Missing`] then.
    pub(super) fn hold(&self, nodes: &[NodeId]) -> Result<(), Error> {
        if self.has_all_nodes() {
            return Ok(());
        }
        let nodes = nodes.iter().copied().map(bits).collect();
        if self.labels_of(&nodes)?.len() == nodes.len() {
            Ok(())
        } else {
            Err(Refusal::Missing.into())
        }
    }

    /// Nothing, unless a new node with `labels` would not be in it for each of
    /// them.
    ///
    /// # Errors
    ///
    /// [`Error::Outside`] then.
    pub(super) fn takes(&self, labels: &[u16]) -> Result<(), Error> {
        let nothing = |nodes: &[u64], _: u16| Ok(nodes.iter().map(|_| None).collect());
        let labels: BTreeSet<_> = labels.iter().copied().collect();
        self.has_in((0, labels.clone()), &labels, &nothing)
    }

    /// Nothing, unless `node` is not in it now, or would not be `after`
    /// something is done to it, or not for a label that it gets.
    ///
    /// # Errors
    ///
    /// [`Refusal::Missing`] or [`Error::Outside`] then.
    pub(super) fn keeps(&self, node: NodeId, after: &After<'_>) -> Result<(), Error> {
        if self.has_all_nodes() {
            return Ok(());
        }
        self.hold(&[node])?;
        let held = host::node_labels(bits(node)).map_err(Refusal::from)?;
        let mut labels: BTreeSet<_> = held.into_iter().collect();
        let mut given = BTreeSet::new();
        match after {
            After::Property(..) => {}
            After::Labeled(label) => given.extend([*label]),
            After::Unlabeled(label) => labels.retain(|other| other != label),
        }
        labels.extend(&given);
        let under = |nodes: &[u64], property| match after {
            After::Property(of, value) if *of == property => Ok(vec![value.cloned()]),
            After::Property(..) | After::Labeled(_) | After::Unlabeled(_) => there(nodes, property),
        };
        self.has_in((bits(node), labels), &given, &under)
    }

    /// Nothing, unless a node with these labels is not in it, or not for each
    /// of `given`.
    fn has_in(
        &self,
        node: (u64, BTreeSet<u16>),
        given: &BTreeSet<u16>,
        under: &Under<'_>,
    ) -> Result<(), Error> {
        let kept = self.narrow(Carried::from([node]), under)?;
        let is_in = kept.values().any(|labels| labels.is_superset(given));
        is_in.then_some(()).ok_or(Error::Outside)
    }
}

/// What each of `nodes` has under `property` now.
fn there(nodes: &[u64], property: u16) -> Result<Vec<Option<host::Value>>, Error> {
    Ok(host::properties_each(nodes, property).map_err(Refusal::from)?)
}
