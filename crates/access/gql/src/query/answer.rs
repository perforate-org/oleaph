//! What a query answers, once the graph is out of it.

use std::cell::Cell;
use std::collections::BTreeMap;

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::plan::Slot;
use crate::row::Row;
use crate::row::element::{Edge, Element, Owner, Walk};
use crate::run::Broken;
use crate::run::changed::is_new;
use crate::run::eval::Sight;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::known::Known;

/// The places in the graph of the vertices that a query added, by what they
/// went by before.
pub(crate) type Placed = BTreeMap<GlobalVertexId, GlobalVertexId>;

/// The rows that a query comes to.
///
/// What a query returns of the graph is a record here. A node has the
/// fields `id`, `labels` and `properties`; an edge `label`, `from`, `to` and
/// `properties`, where `from` and `to` are the ids of nodes; a path `nodes`
/// and `edges`.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

impl Answer {
    /// `rows` of as many values as there are `columns`, the names of them.
    #[must_use]
    pub const fn new(columns: Vec<String>, rows: Vec<Vec<Value>>) -> Self {
        Self { columns, rows }
    }

    /// What its columns are called. Two may be called the same.
    #[must_use]
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Its rows, each a value for each column.
    #[must_use]
    pub fn rows(&self) -> &[Vec<Value>] {
        &self.rows
    }
}

/// Shows what rows hold of the graph, by the names in a catalog.
struct Shown<'a> {
    sight: &'a Sight<'a>,
    catalog: &'a Catalog,
    placed: &'a Placed,
    /// Whether the catalog had no name for something.
    is_strange: Cell<bool>,
}

impl Shown<'_> {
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
    fn value(&self, value: &Value) -> Result<Value, Fault> {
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
            ("id", self.id(vertex)?),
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

    /// What `vertex` goes by in the graph.
    fn id(&self, vertex: GlobalVertexId) -> Result<Value, Fault> {
        let vertex = if is_new(vertex) {
            *self.placed.get(&vertex).ok_or(Fault::NoId)?
        } else {
            vertex
        };
        Ok(Value::Uint64(vertex.to_bits()))
    }

    fn edge(&self, edge: Edge) -> Result<Value, Fault> {
        let label = self.sight.label(edge)?;
        let name = self.name(self.catalog.edge_label_name(label), label.id());
        Ok(record([
            ("label", Value::Text(name)),
            ("from", self.id(edge.from())?),
            ("to", self.id(edge.to())?),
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

/// The record of `fields`.
fn record<const N: usize>(fields: [(&str, Value); N]) -> Value {
    let fields = fields.into_iter();
    Value::Record(
        fields
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}

/// An answer, and whether the catalog lacked a name that it wants.
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "either it lacked a name or it did not"
)]
pub enum Answered {
    /// It had them all.
    Named(Answer),
    /// It lacked one, for which a number stands: a newer one has it.
    Numbered(Answer),
}

/// The answer of `rows`, whose `columns` are in these places, by the
/// names in `catalog`, the vertices the query added where they are `placed`.
pub(crate) async fn answer<G: Graph>(
    known: &mut Known<'_, G>,
    columns: &[(String, Slot)],
    rows: &[Row],
    (catalog, placed): (&Catalog, &Placed),
) -> Result<Answered, Broken<G::Error>> {
    let (shown, is_strange) = known
        .settle(|sight| {
            let shown = Shown {
                sight,
                catalog,
                placed,
                is_strange: Cell::new(false),
            };
            let show = |row: &Row| -> Result<Vec<_>, _> {
                let values = columns.iter().map(|(_, slot)| shown.value(row.get(*slot)));
                values.collect()
            };
            let all: Vec<_> = rows.iter().map(show).collect::<Result<_, _>>()?;
            Ok((all, shown.is_strange.get()))
        })
        .await?;
    let columns = columns.iter().map(|(name, _)| name.clone()).collect();
    let answer = Answer {
        columns,
        rows: shown,
    };
    Ok(if is_strange {
        Answered::Numbered(answer)
    } else {
        Answered::Named(answer)
    })
}
