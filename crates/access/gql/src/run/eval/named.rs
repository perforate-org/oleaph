//! What is told of the graph by the names in a catalog.

use std::cell::Cell;
use std::fmt::Display;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use oleaph_data::PropertyId;

use super::Sight;
use crate::catalog::Catalog;
use crate::plan::expr::{Expr, Told};
use crate::row::Row;
use crate::row::element::Element;
use crate::run::fault::Fault;

/// Says what goes by a number by its name in a catalog.
pub(crate) struct Named<'a> {
    catalog: &'a Catalog,
    /// Whether the catalog had no name for something.
    is_strange: Cell<bool>,
}

impl<'a> Named<'a> {
    /// Says it by the names in `catalog`.
    pub(crate) const fn new(catalog: &'a Catalog) -> Self {
        Self {
            catalog,
            is_strange: Cell::new(false),
        }
    }

    /// Whether the catalog had no name for something that was said.
    pub(crate) const fn is_strange(&self) -> bool {
        self.is_strange.get()
    }

    /// `name`, or the number that has none.
    fn name(&self, name: Option<&impl Display>, number: u16) -> String {
        name.map_or_else(
            || {
                self.is_strange.set(true);
                format!("#{number}")
            },
            ToString::to_string,
        )
    }

    /// The list of `labels`.
    pub(crate) fn labels(&self, labels: &[NodeLabel]) -> Value {
        let labels = labels.iter();
        let labels = labels
            .map(|label| self.name(self.catalog.node_label_name(*label), label.id()))
            .map(Value::Text);
        Value::List(labels.collect())
    }

    /// The text of `label`.
    pub(crate) fn label(&self, label: EdgeLabel) -> Value {
        Value::Text(self.name(self.catalog.edge_label_name(label), label.id()))
    }

    /// The record of `properties`.
    pub(crate) fn properties<'v>(
        &self,
        properties: impl Iterator<Item = (PropertyId, &'v [u8])>,
    ) -> Result<Value, Fault> {
        let properties = properties.map(|(number, value)| {
            let name = self.name(self.catalog.property_name(number), number.get());
            Ok((name, Value::from_binary_bytes(value)?))
        });
        Ok(Value::Record(properties.collect::<Result<_, Fault>>()?))
    }
}

impl Sight<'_> {
    /// `what` of `of`, by the names in `by`.
    pub(super) fn told(
        &self,
        (what, by): (Told, &Catalog),
        of: &Expr,
        row: &Row,
    ) -> Result<Value, Fault> {
        let names = Named::new(by);
        let told = self.told_by(&names, what, self.eval(of, row)?)?;
        if names.is_strange() {
            return Err(Fault::Unlaid);
        }
        Ok(told)
    }

    /// `what` of `value`, which may be a record too where that is of properties.
    fn told_by(&self, named: &Named<'_>, what: Told, value: Value) -> Result<Value, Fault> {
        match (what, Element::of(&value)) {
            _ if value == Value::Null => Ok(Value::Null),
            (Told::Labels, Some(Element::Node(vertex))) => Ok(named.labels(self.labels(*vertex)?)),
            (Told::Labels, Some(Element::Edge(edge))) => {
                Ok(Value::List(vec![named.label(self.label(*edge)?)]))
            }
            (Told::Label, Some(Element::Edge(edge))) => Ok(named.label(self.label(*edge)?)),
            (Told::Label, Some(Element::Node(vertex))) => {
                let first = self.labels(*vertex)?.get(..1).unwrap_or_default();
                let Value::List(first) = named.labels(first) else {
                    return Err(Fault::NoLabels);
                };
                Ok(first.into_iter().next().unwrap_or(Value::Null))
            }
            (Told::Labels | Told::Label, _) => Err(Fault::NoLabels),
            (Told::Whole, None) => Ok(value),
            (Told::Properties | Told::Whole, Some(element)) => {
                let owner = element.owner().ok_or(Fault::NoProperties)?;
                named.properties(self.properties(owner)?)
            }
            (Told::Properties, None) if matches!(value, Value::Record(_)) => Ok(value),
            (Told::Keys, _) => {
                let Value::Record(fields) = self.told_by(named, Told::Properties, value)? else {
                    return Err(Fault::NoProperties);
                };
                let keys = fields.into_iter().map(|(name, _)| Value::Text(name));
                Ok(Value::List(keys.collect()))
            }
            (Told::Properties, None) => Err(Fault::NoProperties),
        }
    }
}
