//! What many vertices or edges have under a few properties, read together
//! and kept nowhere.

use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::Value;
use oleaph_data::{PropertyId, Record};
use oleaph_graph::{GlobalVertexId, PropertyOf};

use super::Facts;
use super::held::unmarked;
use crate::catalog::columns::Cell;
use crate::row::Held;
use crate::row::element::Edge;
use crate::run::Broken;
use crate::run::fault::Fault;
use crate::run::graph::{Graph, RecordOf};

/// What each of some vertices or edges has under one property, NULL where it
/// has nothing.
type Values = Vec<Held>;

/// The value that is kept as `bytes`.
fn read(bytes: &[u8]) -> Result<Held, Fault> {
    // No value that is kept is a part of the graph.
    Ok(Held::Value(Value::from_binary_bytes(bytes)?))
}

impl Facts {
    /// What each of `vertices`, which ascend, has under each of `properties`,
    /// of a graph that nothing changes.
    pub(in crate::run) async fn of_vertices<G: Graph>(
        &mut self,
        graph: &G,
        vertices: &[GlobalVertexId],
        properties: &[PropertyId],
    ) -> Result<Vec<Values>, Broken<G::Error>> {
        let nothing = || vec![None; vertices.len()];
        let mut values: Vec<Vec<Option<Held>>> = properties.iter().map(|_| nothing()).collect();
        for (property, values) in properties.iter().zip(&mut values) {
            self.of_columns(graph, vertices, *property, values).await?;
        }
        let is_whole = |place: usize| {
            let mut held = values.iter().filter_map(|values| values.get(place));
            held.all(Option::is_some)
        };
        let places: Vec<_> = (0..vertices.len())
            .filter(|place| !is_whole(*place))
            .collect();
        let records = places.iter().filter_map(|place| vertices.get(*place));
        let records: Vec<_> = records.copied().map(RecordOf::vertex).collect();
        let mut doubted = BTreeSet::new();
        let mut broken = None;
        let see = |at: usize, bytes: Option<&[u8]>| {
            let (Some(place), None) = (places.get(at), &broken) else {
                return;
            };
            let seen = fill(&mut values, *place, properties, bytes);
            match seen {
                Ok(Lack::Nothing) => {}
                Ok(Lack::Something) => {
                    let vertex = vertices.get(*place);
                    doubted.extend(vertex.map(|vertex| vertex.vgp()));
                }
                Err(error) => broken = Some(error),
            }
        };
        let read = graph.see_records(&records, see).await;
        read.map_err(Broken::Unread)?;
        if let Some(broken) = broken {
            return Err(broken);
        }
        // What is found nowhere may lie where only a newer catalog says.
        let pages = unmarked(doubted.into_iter(), &self.properties);
        if !pages.is_empty() {
            let marks = graph.paged(&pages).await.map_err(Broken::Unread)?;
            for (page, found) in pages.iter().zip(marks) {
                self.properties.mark(page.partition, found.mark)?;
            }
        }
        let values = values.into_iter();
        let or_null = |value: Option<Held>| value.unwrap_or(Held::NOTHING);
        Ok(values
            .map(|values| values.into_iter().map(or_null).collect())
            .collect())
    }

    /// Fills `values` with what each of `vertices` has in the columns for
    /// `property`.
    async fn of_columns<G: Graph>(
        &self,
        graph: &G,
        vertices: &[GlobalVertexId],
        property: PropertyId,
        values: &mut [Option<Held>],
    ) -> Result<(), Broken<G::Error>> {
        for column in self.properties.columns_of(property) {
            let asks = vertices.iter();
            let asks: Vec<_> = asks
                .map(|vertex| PropertyOf::new(*vertex, column))
                .collect();
            let found = graph.read(&asks).await.map_err(Broken::Unread)?;
            for (value, found) in values.iter_mut().zip(found) {
                if let Some(found) = found? {
                    let cell = Cell::new(column, found);
                    let (_, bytes) = self.properties.read(&cell).ok_or(Fault::Unlaid)?;
                    *value = Some(read(&bytes)?);
                }
            }
        }
        Ok(())
    }

    /// What each of `edges` has under each of `properties`, of a graph that
    /// nothing changes.
    pub(in crate::run) async fn of_edges<G: Graph>(
        &self,
        graph: &G,
        edges: &[Edge],
        properties: &[PropertyId],
    ) -> Result<Vec<Values>, Broken<G::Error>> {
        let nothing = || vec![None; edges.len()];
        let mut values: Vec<Vec<Option<Held>>> = properties.iter().map(|_| nothing()).collect();
        // Edges that are alike in a number have one record.
        let mut records: BTreeMap<RecordOf, Vec<usize>> = BTreeMap::new();
        for (place, edge) in edges.iter().enumerate() {
            if let Some(number) = edge.number() {
                let record = RecordOf::edge(edge.ends(), number);
                records.entry(record).or_default().push(place);
            } else if let Some(record) = self.properties.unpacked(*edge)? {
                let _lack = fill_with(&mut values, place, properties, &record)?;
            }
        }
        let (records, places): (Vec<_>, Vec<_>) = records.into_iter().unzip();
        let mut broken = None;
        let see = |at: usize, bytes: Option<&[u8]>| {
            for place in places.get(at).into_iter().flatten() {
                if broken.is_none() {
                    broken = fill(&mut values, *place, properties, bytes).err();
                }
            }
        };
        if !records.is_empty() {
            let read = graph.see_records(&records, see).await;
            read.map_err(Broken::Unread)?;
        }
        if let Some(broken) = broken {
            return Err(broken);
        }
        let or_null = |value: Option<Held>| value.unwrap_or(Held::NOTHING);
        Ok(values
            .into_iter()
            .map(|values| values.into_iter().map(or_null).collect())
            .collect())
    }
}

/// Whether something is still not known of a vertex.
enum Lack {
    Nothing,
    Something,
}

/// Fills in what `values` have nothing of yet at `place`, each of one of
/// `properties`, from the record that is kept as `bytes`.
fn fill<E>(
    values: &mut [Vec<Option<Held>>],
    place: usize,
    properties: &[PropertyId],
    bytes: Option<&[u8]>,
) -> Result<Lack, Broken<E>> {
    match bytes {
        Some(bytes) => {
            let record = Record::read(bytes)?;
            Ok(fill_with(values, place, properties, &record)?)
        }
        None => Ok(Lack::Something),
    }
}

/// As [`fill`], from `record`.
fn fill_with(
    values: &mut [Vec<Option<Held>>],
    place: usize,
    properties: &[PropertyId],
    record: &Record<impl AsRef<[u8]>>,
) -> Result<Lack, Fault> {
    let mut lack = Lack::Nothing;
    for (property, values) in properties.iter().zip(values) {
        if let Some(value @ None) = values.get_mut(place) {
            match record.get(*property) {
                Some(bytes) => *value = Some(read(bytes)?),
                None => lack = Lack::Something,
            }
        }
    }
    Ok(lack)
}
