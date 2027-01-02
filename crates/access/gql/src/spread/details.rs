//! What an answer shows of the vertices and edges in its rows, told by the
//! part of the graph that the rows came from: the answer is then made without
//! another trip.
//!
//! ```text
//! details = count u32 (u64(vertex) count u32 u16(label)*)*
//!           count u32 (element (0 | 1 bytes))*
//! ```

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::io;

use lara_graph::NodeLabel;
use leaph_gql::Value;
use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_graph::{GlobalVertexId, Vgp};

use crate::catalog::layout::Layouts;
use crate::row::element::Element;
use crate::row::{put_value, read_value};
use crate::run::Broken;
use crate::run::facts::held::{Labels, Properties, Read, Records, Want};
use crate::run::graph::Graph;
use crate::spread::apart::Apart;
use crate::spread::shown::Shows;

/// How many vertices and edges are told of at most, and how many bytes of
/// properties, but for the last partition's: the trip for the rest is little
/// next to what it brings.
const MOST: usize = 1 << 12;
const MOST_BYTES: usize = 1 << 20;
/// The most bytes of records that a part of the graph reads for it: where there are
/// more, nothing is told of them.
const MOST_READ: usize = 16_777_216;

/// The labels of some vertices, and the records of some vertices and edges.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Details {
    labels: Labels,
    records: Records,
}

impl Details {
    /// What `values`, which rows hold, show of `graph`, a part of the whole
    /// that has properties as `layouts` say: only what is there.
    ///
    /// # Errors
    ///
    /// Why the graph could not be read.
    pub(crate) async fn of<'v, E, G>(
        graph: &G,
        layouts: Layouts,
        values: impl Iterator<Item = Cow<'v, Value>> + Send,
    ) -> Result<Self, E>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        let mut parts: BTreeMap<Vgp, BTreeSet<Want>> = BTreeMap::new();
        let shows = Shows::default();
        let all = values.flat_map(|value| shows.wants(&value));
        for want in all.take(MOST) {
            let _is_new = parts.entry(want.vgp()).or_default().insert(want);
        }
        let known = Properties::laid(layouts);
        let mut told = Self::default();
        for wants in parts.into_values() {
            match told.add(graph, wants, &known).await {
                // What does not fit has no more to tell.
                Ok(bytes) if MOST_BYTES.checked_sub(bytes).is_none() => break,
                Ok(_) | Err(Apart::Elsewhere(_) | Apart::Everywhere) => {}
                Err(Apart::Unread(error)) => return Err(error),
            }
        }
        Ok(told)
    }

    /// Reads `wants` from `graph` too, of which no more is `known`
    /// than that: how many bytes the records are now.
    async fn add<E, G>(
        &mut self,
        graph: &G,
        wants: BTreeSet<Want>,
        known: &Properties,
    ) -> Result<usize, Apart<E>>
    where
        E: Error + Send,
        G: Graph<Error = Apart<E>>,
    {
        // Whoever asks the graph itself hears why it refused.
        match Read::within(graph, wants, known, MOST_READ).await {
            // What does not fit is not told.
            Ok(None) => return Ok(MOST_READ),
            Ok(Some(read)) => {
                let (labels, records) = read.plain(known);
                self.extend(Self { labels, records });
            }
            Err(Broken::Unread(error)) => return Err(error),
            Err(_) => {}
        }
        Ok(self.records.values().flatten().map(Vec::len).sum())
    }

    /// Takes in what another part of the graph told.
    pub(crate) fn extend(&mut self, other: Self) {
        self.labels.extend(other.labels);
        self.records.extend(other.records);
    }

    /// The labels, and the records.
    pub(crate) fn into_parts(self) -> (Labels, Records) {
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
            let owner = read_value(reader)?;
            let owner = Element::of(&owner).and_then(Element::owner);
            let owner = owner.ok_or(DecodeError::Invalid)?;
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
