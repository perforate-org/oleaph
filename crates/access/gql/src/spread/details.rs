//! What an answer shows of the vertices and edges in its rows, told by the
//! part of the graph that the rows came from: the answer is then made without
//! another trip.
//!
//! ```text
//! details = count u32 (u64(vertex) count u32 u16(label)*)*
//!           count u32 (element (0 | 1 bytes))*
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::io;

use futures_util::future::try_join;
use lara_graph::NodeLabel;
use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_graph::{GlobalVertexId, NodeLabels, Vgp};

use crate::query::answer::shows;
use crate::row::element::{Element, Owner};
use crate::row::{put_count, put_value, read_value};
use crate::run::facts::{Want, place};
use crate::run::graph::Graph;
use crate::spread::fragment::Apart;

/// How many vertices and edges are told of at most, and how many bytes of
/// properties, but for the last partition's: the trip for the rest is little
/// next to what it brings.
const MOST: usize = 1 << 12;
const MOST_BYTES: usize = 1 << 20;

/// The labels of some vertices, and the records of some vertices and edges.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Details {
    labels: BTreeMap<GlobalVertexId, Vec<NodeLabel>>,
    records: BTreeMap<Owner, Option<Vec<u8>>>,
}

impl Details {
    /// What `values`, which rows hold, show of `graph`, a part of the whole:
    /// only what is there.
    ///
    /// # Errors
    ///
    /// Why the graph could not be read.
    pub(crate) async fn of<'v, E, G>(
        graph: &G,
        values: impl Iterator<Item = &'v Value> + Send,
    ) -> Result<Self, E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        let mut parts: BTreeMap<Vgp, BTreeSet<Want>> = BTreeMap::new();
        for want in values.flat_map(shows).take(MOST) {
            let _is_new = parts.entry(want.vgp()).or_default().insert(want);
        }
        let mut told = Self::default();
        for wants in parts.into_values() {
            match told.add(graph, wants).await {
                // What does not fit has no more to tell.
                Ok(bytes) if MOST_BYTES.checked_sub(bytes).is_none() => break,
                Ok(_) | Err(Apart::Elsewhere(_) | Apart::Everywhere) => {}
                Err(Apart::Unread(error)) => return Err(error),
            }
        }
        Ok(told)
    }

    /// Reads `wants` from `graph` too: how many bytes the records are now.
    async fn add<E, G>(&mut self, graph: &G, wants: BTreeSet<Want>) -> Result<usize, Apart<E>>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        let (mut vertices, mut owners) = (Vec::new(), Vec::new());
        for want in wants {
            match want {
                Want::Vertex(vertex) | Want::Labels(vertex) => vertices.push(vertex),
                Want::Record(owner) => owners.extend(place(owner).map(|record| (owner, record))),
            }
        }
        let (owners, records): (Vec<_>, Vec<_>) = owners.into_iter().unzip();
        let asks: Vec<_> = vertices.iter().copied().map(NodeLabels::new).collect();
        let (found, held) = try_join(graph.read(&asks), graph.records(&records)).await?;
        // Whoever asks the graph itself hears why it refused.
        let found = vertices.into_iter().zip(found);
        self.labels
            .extend(found.filter_map(|(vertex, labels)| Some((vertex, labels.ok()?))));
        self.records.extend(owners.into_iter().zip(held));
        Ok(self.records.values().flatten().map(Vec::len).sum())
    }

    /// Takes in what another part of the graph told.
    pub(crate) fn extend(&mut self, other: Self) {
        self.labels.extend(other.labels);
        self.records.extend(other.records);
    }

    /// The labels, and the records.
    #[expect(clippy::type_complexity, reason = "two maps, taken apart")]
    pub(crate) fn into_parts(
        self,
    ) -> (
        BTreeMap<GlobalVertexId, Vec<NodeLabel>>,
        BTreeMap<Owner, Option<Vec<u8>>>,
    ) {
        (self.labels, self.records)
    }

    /// Appends them.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.labels.len())?;
        for (vertex, labels) in &self.labels {
            out.extend_from_slice(&vertex.to_bits().to_le_bytes());
            put_count(out, labels.len())?;
            out.extend(labels.iter().flat_map(|label| label.id().to_le_bytes()));
        }
        put_count(out, self.records.len())?;
        for (owner, record) in &self.records {
            put_value(out, &Element::from(*owner).into_value())?;
            out.push(u8::from(record.is_some()));
            if let Some(record) = record {
                put_bytes(out, record)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Self::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let labels = (0..reader.read::<u32>()?).map(|_| {
            let vertex = GlobalVertexId::from_bits(reader.read()?).ok_or(DecodeError::Invalid)?;
            let labels = (0..reader.read::<u32>()?).map(|_| Ok(NodeLabel::new(reader.read()?)));
            Ok((vertex, labels.collect::<Result<_, DecodeError>>()?))
        });
        let labels = labels.collect::<Result<_, DecodeError>>()?;
        let records = (0..reader.read::<u32>()?).map(|_| {
            let owner = Element::owner(&read_value(reader)?).ok_or(DecodeError::Invalid)?;
            let record = match reader.read::<u8>()? {
                0 => None,
                1 => Some(reader.bytes()?.to_vec()),
                other => return Err(DecodeError::Tag(other)),
            };
            Ok((owner, record))
        });
        Ok(Self {
            labels,
            records: records.collect::<Result<_, DecodeError>>()?,
        })
    }
}
