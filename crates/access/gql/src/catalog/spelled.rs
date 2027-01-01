//! What a graph has, by the names that a catalog gives it, for whoever reads
//! it outside of a query.

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use oleaph_data::Record;
use oleaph_graph::Row;

use super::Catalog;
use super::columns::Cell;
use super::name::Name;
use super::numbers::as_named;
use super::table::Rows;

/// Reads what a graph has by the names of a catalog.
#[derive(Debug, Clone, Copy)]
pub struct Spelled<'c>(&'c Catalog);

/// Properties by their names, in the order of their numbers.
pub type Properties = Vec<(Name, Value)>;

impl<'c> Spelled<'c> {
    /// By the names of `catalog`.
    #[must_use]
    pub const fn by(catalog: &'c Catalog) -> Self {
        Self(catalog)
    }

    /// What `label` of a vertex is called, or its number where it is not.
    #[must_use]
    pub fn node_label(self, label: NodeLabel) -> Name {
        self.0.called(Rows::Nodes(label))
    }

    /// What `label` of an edge, as the graph has it, is called, likewise.
    #[must_use]
    pub fn edge_label(self, label: EdgeLabel) -> Name {
        self.0.called(Rows::Edges(as_named(label)))
    }

    /// The properties in `record`: none where it cannot be read.
    #[must_use]
    pub fn record(self, record: &Record) -> Properties {
        let known = record.iter().map(|(property, bytes)| {
            let value = Value::from_binary_bytes(bytes);
            let value = value.unwrap_or_else(|_| Value::Bytes(bytes.to_vec()));
            (self.0.property_called(property), value)
        });
        known.collect()
    }

    /// All the properties of the vertex that is as `row` in the graph and has
    /// `record` beside it. What a program keeps under a number of its own, which
    /// no name is for, is bytes.
    #[must_use]
    pub fn vertex(self, row: &Row, record: Record) -> Properties {
        let layouts = self.0.layouts();
        let (mut cells, mut others) = (Vec::new(), Vec::new());
        for (column, value) in &row.values {
            let cell = Cell::new(*column, *value);
            if layouts.read(&cell).is_some() {
                cells.push(cell);
            } else {
                let bytes = Value::Bytes(value.bytes().to_vec());
                others.push((Name::numbered(column.id()), bytes));
            }
        }
        let whole = layouts.whole(record.clone(), &cells).unwrap_or(record);
        self.record(&whole).into_iter().chain(others).collect()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_graph::{AnyProperty, EdgeValue, Ends, GlobalVertexId, PropertyValue};

    use super::*;
    use crate::catalog::Named;
    use crate::catalog::layout::Bond;
    use crate::catalog::numbers::Form;

    fn name(text: &str) -> Name {
        text.parse().unwrap()
    }

    #[test]
    fn what_has_no_name_goes_by_its_number() {
        let catalog = Catalog::default();
        let named = |text| Named::NodeLabel(name(text));
        let catalog = catalog.learn(&[named("Person")]).unwrap();
        let by = Spelled::by(&catalog);
        let person = catalog.node_label(&name("Person")).unwrap();
        assert_eq!(by.node_label(person), name("Person"));
        assert_eq!(by.node_label(NodeLabel::new(7)).as_str(), "7");
        assert_eq!(by.edge_label(EdgeLabel::new(7)).as_str(), "7");
    }

    #[test]
    fn an_edge_is_known_by_what_it_carries() {
        let catalog = Catalog::default();
        let catalog = catalog.learn(&[Named::EdgeLabel(name("KNOWS"))]).unwrap();
        let by = Spelled::by(&catalog);
        let label = catalog.edge_label(&name("KNOWS")).unwrap();
        let vertex = |bits| GlobalVertexId::from_bits(bits).unwrap();
        let ends = |of| Ends::new(vertex(1), of, vertex(2));
        let value = EdgeValue::of(&7_u64).unwrap();
        assert_eq!(Bond::of(ends(label), None), Bond::Bare(ends(label)));
        let numbered = ends(Form::Numbered.label(label).unwrap());
        assert_eq!(by.edge_label(numbered.label()), name("KNOWS"));
        let Bond::Numbered(edge) = Bond::of(numbered, Some(value)) else {
            panic!("it is numbered");
        };
        assert_eq!((edge.ends, edge.number), (numbered, 7));
        let packed = ends(Form::Packed.label(label).unwrap());
        assert_eq!(Bond::of(packed, Some(value)), Bond::Packed(packed, value));
        let own = ends(EdgeLabel::new(3));
        assert_eq!(Bond::of(own, Some(value)), Bond::Valued(own, value));
    }

    #[test]
    fn a_vertex_has_what_its_record_and_the_graph_keep() {
        let catalog = Catalog::default();
        let catalog = catalog.learn(&[Named::Property(name("age"))]).unwrap();
        let by = Spelled::by(&catalog);
        let age = catalog.property(&name("age")).unwrap();
        let bytes = Value::Int64(42).to_binary_bytes().unwrap();
        let record = Record::of([(age, bytes)]).unwrap();
        let row = |values| Row::new(GlobalVertexId::from_bits(1).unwrap(), Vec::new(), values);
        let known = (name("age"), Value::Int64(42));
        let alone = by.vertex(&row(Vec::new()), record.clone());
        assert_eq!(alone, std::slice::from_ref(&known));
        let own = PropertyValue::of(&[1_u8, 2]).unwrap();
        let kept = by.vertex(&row(vec![(AnyProperty::new(9), own)]), record);
        assert_eq!(kept, [known, (Name::numbered(9), Value::Bytes(vec![1, 2]))]);
    }
}
