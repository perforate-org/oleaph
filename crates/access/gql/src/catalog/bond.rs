//! An edge as a graph has it.

use oleaph_data::NodeId;
use oleaph_graph::{Change, EdgeIntent, EdgeValue, Ends, GlobalVertexId};

use crate::catalog::layout::packed;

/// An edge that has properties: its ends, with the label of such edges, and
/// the number that it carries. That says what it has, or where the graph keeps
/// that; the label tells which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_structs, reason = "that says which it is")]
pub struct Numbered {
    /// Its ends.
    pub ends: Ends,
    /// Its number, which no other edge alike has, nor any that leaves the same
    /// vertex where it does not say what the edge has.
    pub number: u64,
}

/// An edge with what it carries, which tells it from those alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a graph has no others")]
pub enum Bond {
    /// One without properties. It carries nothing: any of those alike will do.
    Bare(Ends),
    /// One that carries the number by which the graph keeps its properties.
    Numbered(Numbered),
    /// One that carries its properties, as this value. No other alike does.
    Packed(Ends, EdgeValue),
    /// One under a label that a program numbered, which carries this value for
    /// that program: no query sees what it is.
    Valued(Ends, EdgeValue),
}

impl Bond {
    /// The vertices that it is between, and the label that the graph has it
    /// under.
    #[must_use]
    pub const fn ends(&self) -> Ends {
        match self {
            Self::Bare(ends)
            | Self::Numbered(Numbered { ends, .. })
            | Self::Packed(ends, _)
            | Self::Valued(ends, _) => *ends,
        }
    }

    /// It, as the entries of indexes tell of it; `None` for one without
    /// properties, which has none.
    #[must_use]
    pub fn numbered(&self) -> Option<Numbered> {
        match self {
            Self::Bare(_) | Self::Valued(..) => None,
            Self::Numbered(edge) => Some(*edge),
            Self::Packed(ends, value) => Some(Numbered {
                ends: *ends,
                number: packed(value)?,
            }),
        }
    }

    /// The change that adds it, whatever others there are: `None` for one that
    /// no graph can have.
    #[must_use]
    pub fn added(&self) -> Option<Change> {
        self.change(Change::AddEdge, |ends, value| Change::AddEdgeWithValue {
            ends,
            value,
        })
    }

    /// The change that takes it away, likewise.
    #[must_use]
    pub fn removed(&self) -> Option<Change> {
        self.change(Change::RemoveEdge, |ends, value| {
            Change::RemoveEdgeWithValue { ends, value }
        })
    }

    /// What adds it to a graph that has none like it where none may be,
    /// likewise.
    #[must_use]
    pub fn link(&self) -> Option<EdgeIntent> {
        let link = self.added()?.intent()?;
        Some(match self {
            Self::Bare(_) | Self::Numbered(_) | Self::Valued(..) => link,
            Self::Packed(..) => link.alone(),
        })
    }

    /// What takes it out of the graph, likewise.
    #[must_use]
    pub fn unlink(&self) -> Option<EdgeIntent> {
        self.removed()?.intent()
    }

    /// The change to its ends that `bare` makes for one that carries nothing,
    /// and `carrying` with what another carries.
    fn change(
        &self,
        bare: fn(Ends) -> Change,
        carrying: fn(Ends, EdgeValue) -> Change,
    ) -> Option<Change> {
        Some(match self {
            Self::Bare(ends) => bare(*ends),
            Self::Numbered(Numbered { ends, number }) => {
                carrying(*ends, EdgeValue::of(number).ok()?)
            }
            Self::Packed(ends, value) | Self::Valued(ends, value) => carrying(*ends, *value),
        })
    }
}

/// `vertex`, as what is kept beside it goes by it.
pub(crate) const fn node_of(vertex: GlobalVertexId) -> NodeId {
    let [_, _, high, low, number @ ..] = vertex.to_bits().to_be_bytes();
    NodeId::new(u16::from_be_bytes([high, low]), u32::from_be_bytes(number))
}
