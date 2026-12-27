//! How what rows hold of the graph is shown, once the graph is out of it.

use std::cell::Cell;
use std::collections::BTreeSet;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::row::element::{Edge, Element, Owner, Walk};
use crate::run::eval::Sight;
use crate::run::facts::Facts;
use crate::run::facts::held::Want;
use crate::run::fault::Fault;

/// Shows what rows hold of the graph, by the names in a catalog.
pub(crate) struct Shown<'a> {
    sight: &'a Sight<'a>,
    catalog: &'a Catalog,
    /// Whether the catalog had no name for something.
    is_strange: Cell<bool>,
}

impl<'a> Shown<'a> {
    /// Shows what `sight` sees, by the names in `catalog`.
    pub(crate) const fn new(sight: &'a Sight<'a>, catalog: &'a Catalog) -> Self {
        Self {
            sight,
            catalog,
            is_strange: Cell::new(false),
        }
    }

    /// Whether the catalog had no name for something that was shown.
    pub(crate) const fn is_strange(&self) -> bool {
        self.is_strange.get()
    }

    /// `name`, or the number that has none.
    fn name(&self, name: Option<&Name>, number: u16) -> String {
        name.map_or_else(
            || {
                self.is_strange.set(true);
                format!("#{number}")
            },
            ToString::to_string,
        )
    }

    /// `value` without the graph in it.
    pub(crate) fn value(&self, value: &Value) -> Result<Value, Fault> {
        match (value, Element::of(value)) {
            (Value::List(entries), _) => {
                let entries = entries.iter().map(|entry| self.value(entry));
                Ok(Value::List(entries.collect::<Result<_, _>>()?))
            }
            (Value::Record(fields), _) => {
                let fields = fields
                    .iter()
                    .map(|(name, field)| Ok((name.clone(), self.value(field)?)));
                Ok(Value::Record(fields.collect::<Result<_, Fault>>()?))
            }
            (_, Some(Element::Node(vertex))) => self.node(*vertex),
            (_, Some(Element::Edge(edge))) => self.edge(*edge),
            (_, Some(Element::Walk(walk))) => self.walk(walk),
            _ => Ok(value.clone()),
        }
    }

    fn node(&self, vertex: GlobalVertexId) -> Result<Value, Fault> {
        let labels = self.sight.labels(vertex)?.iter();
        let labels = labels
            .map(|label| self.name(self.catalog.node_label_name(*label), label.id()))
            .map(Value::Text);
        Ok(record([
            ("id", self.sight.id(vertex)),
            ("labels", Value::List(labels.collect())),
            ("properties", self.properties(Owner::Node(vertex))?),
        ]))
    }

    /// The properties of `owner`, by their names.
    fn properties(&self, owner: Owner) -> Result<Value, Fault> {
        let properties = self.sight.properties(owner)?.map(|(number, value)| {
            let name = self.name(self.catalog.property_name(number), number.get());
            Ok((name, Value::from_binary_bytes(value)?))
        });
        Ok(Value::Record(properties.collect::<Result<_, Fault>>()?))
    }

    fn edge(&self, edge: Edge) -> Result<Value, Fault> {
        let label = self.sight.label(edge)?;
        let name = self.name(self.catalog.edge_label_name(label), label.id());
        Ok(record([
            ("label", Value::Text(name)),
            ("from", self.sight.id(edge.from())),
            ("to", self.sight.id(edge.to())),
            ("properties", self.properties(Owner::Edge(edge))?),
        ]))
    }

    fn walk(&self, walk: &Walk) -> Result<Value, Fault> {
        let nodes = walk.vertices().map(|vertex| self.node(vertex));
        let edges = walk.edges().map(|edge| self.edge(edge));
        Ok(record([
            ("nodes", Value::List(nodes.collect::<Result<_, _>>()?)),
            ("edges", Value::List(edges.collect::<Result<_, _>>()?)),
        ]))
    }
}

/// Tells what is to be known of the graph to show values, of which nothing is
/// known.
#[derive(Debug, Default)]
pub(crate) struct Shows {
    nothing: Facts,
    catalog: Catalog,
}

impl Shows {
    /// What is to be known to show `value`.
    pub(crate) fn wants(&self, value: &Value) -> BTreeSet<Want> {
        let sight = Sight::new(&self.nothing);
        let _of_nothing = Shown::new(&sight, &self.catalog).value(value);
        sight.into_missing()
    }
}

/// The record of `fields`.
fn record<const N: usize>(fields: [(&str, Value); N]) -> Value {
    let fields = fields.into_iter();
    Value::Record(
        fields
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}
