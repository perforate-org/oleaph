//! An edge as a graph has it.

use oleaph_graph::{EdgeIntent, EdgeValue, Ends};

use crate::catalog::index::entry::Numbered;
use crate::catalog::layout::packed;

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
}

impl Bond {
    /// The vertices that it is between, and the label that the graph has it
    /// under.
    #[must_use]
    pub const fn ends(&self) -> Ends {
        match self {
            Self::Bare(ends) | Self::Numbered(Numbered { ends, .. }) | Self::Packed(ends, _) => {
                *ends
            }
        }
    }

    /// It, as the entries of indexes tell of it; `None` for one without
    /// properties, which has none.
    #[must_use]
    pub fn numbered(&self) -> Option<Numbered> {
        match self {
            Self::Bare(_) => None,
            Self::Numbered(edge) => Some(*edge),
            Self::Packed(ends, value) => Some(Numbered {
                ends: *ends,
                number: packed(value)?,
            }),
        }
    }

    /// What adds it to the graph: `None` for one that no graph can have.
    #[must_use]
    pub fn link(&self) -> Option<EdgeIntent> {
        match self {
            Self::Bare(ends) => Some(EdgeIntent::link(*ends)),
            Self::Numbered(Numbered { ends, number }) => {
                let value = EdgeValue::of(number).ok()?;
                Some(EdgeIntent::link_with_value(*ends, value))
            }
            Self::Packed(ends, value) => Some(EdgeIntent::link_with_value(*ends, *value).alone()),
        }
    }

    /// What takes it out of the graph, likewise.
    #[must_use]
    pub fn unlink(&self) -> Option<EdgeIntent> {
        match self {
            Self::Bare(ends) => Some(EdgeIntent::unlink(*ends)),
            Self::Numbered(Numbered { ends, number }) => {
                let value = EdgeValue::of(number).ok()?;
                Some(EdgeIntent::unlink_with_value(*ends, value))
            }
            Self::Packed(ends, value) => Some(EdgeIntent::unlink_with_value(*ends, *value)),
        }
    }
}
