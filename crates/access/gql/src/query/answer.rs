//! What a query answers, once the graph is out of it.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::io;

use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_graph::GlobalVertexId;

use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::plan::Slot;
use crate::row::element::{Edge, Element, Owner, Walk};
use crate::row::{Row, put_count, put_value, read_value};
use crate::run::Broken;
use crate::run::eval::Sight;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::known::Known;

/// The rows that a query comes to.
///
/// What a query returns of the graph is a record here. A node has the
/// fields `id`, `labels` and `properties`; an edge `label`, `from`, `to` and
/// `properties`, where `from` and `to` are the ids of nodes; a path `nodes`
/// and `edges`. An id is NULL where one transaction added the node, returned
/// it and took it away again.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
    count: usize,
}

impl Answer {
    /// `rows` of as many values as there are `columns`, the names of them.
    #[must_use]
    pub const fn new(columns: Vec<String>, rows: Vec<Vec<Value>>) -> Self {
        Self {
            count: rows.len(),
            columns,
            rows,
        }
    }

    /// The answer of what changed `count` rows and returns nothing.
    const fn counting(count: usize) -> Self {
        Self {
            columns: Vec::new(),
            rows: Vec::new(),
            count,
        }
    }

    /// How many rows it has, or of the table that a change was made to where
    /// that returns nothing and was [asked](crate::Text::counted) to count
    /// them.
    #[must_use]
    pub const fn count(&self) -> usize {
        self.count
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

    /// Appends it to `out`.
    ///
    /// # Errors
    ///
    /// When it is too large to encode.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.columns.len())?;
        for column in &self.columns {
            put_bytes(out, column.as_bytes())?;
        }
        put_count(out, self.count)?;
        let mut values = self.rows.iter().flatten();
        values.try_for_each(|value| put_value(out, value))
    }

    /// Reads what [`Self::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is no answer.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let columns = (0..reader.read::<u32>()?).map(|_| {
            let column = str::from_utf8(reader.bytes()?);
            column.map(str::to_owned).map_err(|_| DecodeError::Invalid)
        });
        let columns: Vec<_> = columns.collect::<Result<_, _>>()?;
        let count = reader.read::<u32>()?;
        if columns.is_empty() {
            // They take no bytes, however many are said to come.
            let count = usize::try_from(count).map_err(|_| DecodeError::Invalid)?;
            return Ok(Self::counting(count));
        }
        let rows = (0..count).map(|_| {
            let row = columns.iter().map(|_| read_value(reader));
            row.collect()
        });
        let rows = rows.collect::<Result<_, _>>()?;
        Ok(Self::new(columns, rows))
    }
}

/// An answer as of before the vertices that its query added have a place in
/// the graph: it shows them, but for their ids.
#[derive(Debug, Clone, PartialEq)]
pub struct Unplaced(Answer);

impl Unplaced {
    /// That of a change of `count` rows, which returns nothing.
    pub(crate) const fn counting(count: usize) -> Self {
        Self(Answer::counting(count))
    }

    /// It, where the query added nothing.
    pub(crate) fn whole(self) -> Answer {
        self.0
    }

    /// Whether it has the id of a new vertex.
    #[must_use]
    pub fn is_awaiting(&self) -> bool {
        self.0.rows.iter().flatten().any(is_awaiting)
    }

    /// It as the answer, each vertex of
    /// [`Changes::added`](crate::Changes::added) by what `placed` has for it.
    /// The id of one that was taken away again, and so never has a place, is
    /// NULL.
    #[must_use]
    pub fn placed(self, placed: &BTreeMap<GlobalVertexId, GlobalVertexId>) -> Answer {
        let mut answer = self.0;
        for value in answer.rows.iter_mut().flatten() {
            place(value, placed);
        }
        answer
    }
}

/// Whether `value` has the id of a new vertex: that is all that it has left
/// of the graph.
fn is_awaiting(value: &Value) -> bool {
    if let Value::List(entries) = value {
        entries.iter().any(is_awaiting)
    } else if let Value::Record(fields) = value {
        fields.iter().any(|(_, field)| is_awaiting(field))
    } else {
        Element::of(value).is_some()
    }
}

/// Puts the ids of new vertices, as they are `placed`, into `value`: they are
/// all that it has left of the graph.
fn place(value: &mut Value, placed: &BTreeMap<GlobalVertexId, GlobalVertexId>) {
    if let Some(Element::Id(vertex)) = Element::of(value) {
        let id = placed.get(vertex).map(|vertex| vertex.to_bits());
        *value = id.map_or(Value::Null, Value::Uint64);
    } else if let Value::List(entries) = value {
        for entry in entries {
            place(entry, placed);
        }
    } else if let Value::Record(fields) = value {
        for (_, field) in fields {
            place(field, placed);
        }
    }
}

/// Shows what rows hold of the graph, by the names in a catalog.
struct Shown<'a> {
    sight: &'a Sight<'a>,
    catalog: &'a Catalog,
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
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "either it lacked a name or it did not"
)]
pub enum Answered<A = Answer> {
    /// It had them all.
    Named(A),
    /// It lacked one, for which a number stands: a newer one has it.
    Numbered(A),
}

/// The answer of `rows`, whose `columns` are in these places, by the
/// names in `catalog`.
pub(crate) async fn answer<G: Graph>(
    known: &mut Known<'_, G>,
    columns: &[(String, Slot)],
    rows: &[Row],
    catalog: &Catalog,
) -> Result<Answered<Unplaced>, Broken<G::Error>> {
    let (shown, is_strange) = known
        .settle(|sight| {
            let shown = Shown {
                sight,
                catalog,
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
    let answer = Unplaced(Answer::new(columns, shown));
    Ok(if is_strange {
        Answered::Numbered(answer)
    } else {
        Answered::Named(answer)
    })
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use oleaph_codec::Reader;

    use super::Answer;

    #[test]
    fn an_answer_comes_back_as_it_was() {
        let columns = vec!["a".to_owned(), "b".to_owned()];
        let rows = vec![vec![Value::Uint64(1), Value::Null]; 3];
        let whole = Answer::new(columns, rows);
        assert_eq!(whole.count(), 3);
        for answer in [whole, Answer::default(), Answer::counting(7)] {
            let mut bytes = Vec::new();
            answer.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            assert_eq!(Answer::decode(&mut reader), Ok(answer));
            assert_eq!(reader.finish(), Ok(()));
        }
    }

    #[test]
    fn rows_without_columns_are_only_counted() {
        let bytes = [0, 0, 0, 0, 2, 0, 0, 0];
        let read = Answer::decode(&mut Reader::new(&bytes)).unwrap();
        assert_eq!((read.count(), read.rows().len()), (2, 0));
    }
}
