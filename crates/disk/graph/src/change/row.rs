//! A vertex as a version left it, for whoever keeps a copy of it elsewhere.
//!
//! ```text
//! row = vertex u64 | count u16 | label u16 … | count u16 | (property u16 | value) …
//! ```

use lara_graph::NodeLabel;
use oleaph_codec::{DecodeError, Reader};

use crate::Partitions;
use crate::found::Found;
use crate::id::GlobalVertexId;
use crate::read::GraphRead;
use crate::value::{AnyProperty, PropertyValue};

/// All that the graph has at a vertex but its edges.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Row {
    /// The vertex.
    pub vertex: GlobalVertexId,
    /// Its labels, ascending.
    pub labels: Vec<NodeLabel>,
    /// What it has under each property, ascending.
    pub values: Vec<(AnyProperty, PropertyValue)>,
}

impl Row {
    /// `vertex` with these `labels` and `values`, each ascending.
    #[must_use]
    pub const fn new(
        vertex: GlobalVertexId,
        labels: Vec<NodeLabel>,
        values: Vec<(AnyProperty, PropertyValue)>,
    ) -> Self {
        Self {
            vertex,
            labels,
            values,
        }
    }

    /// What `graph` has at `vertex`: `None` when there is no such vertex there.
    #[must_use]
    pub fn at(vertex: GlobalVertexId, graph: &Partitions) -> Option<Self> {
        let Found::Labels(labels) = graph.read(&GraphRead::Labels(vertex)).ok()? else {
            return None;
        };
        let Found::Properties(values) = graph.read(&GraphRead::Properties(vertex)).ok()? else {
            return None;
        };
        Some(Self::new(vertex, labels, values))
    }

    /// Appends it as the module docs write it: no vertex has more labels or
    /// properties than there are numbers for.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let count = |all: usize| u16::try_from(all).unwrap_or(u16::MAX).to_le_bytes();
        out.extend_from_slice(&self.vertex.to_bits().to_le_bytes());
        out.extend_from_slice(&count(self.labels.len()));
        let labels = self.labels.iter().take(usize::from(u16::MAX));
        out.extend(labels.flat_map(|label| label.id().to_le_bytes()));
        out.extend_from_slice(&count(self.values.len()));
        for (property, value) in self.values.iter().take(usize::from(u16::MAX)) {
            out.extend_from_slice(&property.id().to_le_bytes());
            value.encode(out);
        }
    }

    /// Takes one, as [`Self::encode`] wrote it, off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let vertex = GlobalVertexId::decode(reader)?;
        let labels = 0..reader.read::<u16>()?;
        let labels = labels.map(|_| Ok(NodeLabel::new(reader.read()?)));
        let labels = labels.collect::<Result<_, DecodeError>>()?;
        let values = 0..reader.read::<u16>()?;
        let values = values.map(|_| {
            let property = AnyProperty::new(reader.read()?);
            Ok((property, PropertyValue::decode(reader)?))
        });
        Ok(Self {
            vertex,
            labels,
            values: values.collect::<Result<_, DecodeError>>()?,
        })
    }
}
