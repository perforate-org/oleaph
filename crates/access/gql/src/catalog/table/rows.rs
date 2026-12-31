//! What a table is of, which its indexes are of as well.

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_data::PropertyId;

use crate::catalog::index::Carriers;
use crate::catalog::index::by::By;
use crate::catalog::permit::visible::Visible;
use crate::catalog::permit::writable::Writable;

/// What the rows of a table are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "a graph has nothing else")]
pub enum Rows {
    /// The vertices that carry a label.
    Nodes(NodeLabel),
    /// The edges that do.
    Edges(EdgeLabel),
}

/// A label that has no name any more, and whatever has it still.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Discarded {
    rows: Rows,
    /// The version of the catalog that it lost its name in: another may get its
    /// number later, and lose it too.
    at: u64,
}

impl Discarded {
    /// That of `rows`, which lost its name `at` a version.
    pub(in crate::catalog) const fn new(rows: Rows, at: u64) -> Self {
        Self { rows, at }
    }

    /// What has the label.
    #[must_use]
    pub const fn rows(self) -> Rows {
        self.rows
    }

    /// The version that it lost its name in.
    pub(in crate::catalog) const fn at(self) -> u64 {
        self.at
    }
}

/// The column that a sequence belongs to: it goes with that.
pub(crate) type Owner = (Rows, PropertyId);

impl Rows {
    /// What an index of them is of.
    #[must_use]
    pub const fn carriers(self) -> Carriers {
        match self {
            Self::Nodes(label) => Carriers::Nodes(label),
            Self::Edges(label) => Carriers::Edges(label),
        }
    }

    /// Those that `carriers` are, whichever end tells them.
    #[must_use]
    pub const fn under(carriers: Carriers) -> Self {
        match carriers {
            Carriers::Nodes(label) => Self::Nodes(label),
            Carriers::Edges(label) | Carriers::EdgesAt(_, label) => Self::Edges(label),
        }
    }

    /// Whether `carriers` are these, or they as an end tells them.
    pub(crate) fn are(self, carriers: Carriers) -> bool {
        Self::under(carriers) == self
    }

    pub(crate) const fn number(self) -> u16 {
        match self {
            Self::Nodes(label) => label.id(),
            Self::Edges(label) => label.id(),
        }
    }

    /// How many tags there are: this is that of nothing.
    pub(crate) const TAGS: u8 = 2;

    pub(crate) const fn tag(self) -> u8 {
        match self {
            Self::Nodes(_) => 0,
            Self::Edges(_) => 1,
        }
    }

    pub(crate) const fn of(tag: u8, number: u16) -> Option<Self> {
        match tag {
            0 => Some(Self::Nodes(NodeLabel::new(number))),
            1 => Some(Self::Edges(EdgeLabel::new(number))),
            _ => None,
        }
    }

    /// Whether they are `visible`.
    pub(crate) fn are_seen(self, visible: &Visible) -> bool {
        match self {
            Self::Nodes(label) => visible.has_nodes(label),
            Self::Edges(label) => visible.has_edges(label),
        }
    }

    /// Whether a permit to change them names them.
    pub(crate) fn are_named(self, writable: &Writable) -> bool {
        match self {
            Self::Nodes(label) => writable.names_nodes(label),
            Self::Edges(label) => writable.names_edges(label),
        }
    }

    /// Whether some of them may be made with `property` or get another.
    pub(crate) fn may_be_written(self, writable: &Writable, property: PropertyId) -> bool {
        self.are_named(writable)
            && match self {
                Self::Nodes(label) => writable.may_write_nodes(label, property),
                Self::Edges(label) => writable.may_write_edges(label, property),
            }
    }

    /// Whether some of them may be made.
    pub(crate) fn may_be_made(self, writable: &Writable) -> bool {
        match self {
            Self::Nodes(label) => writable.may_make_nodes(label),
            Self::Edges(label) => writable.may_make_edges(label),
        }
    }

    /// Whether what all of them have under each property of `by` is `visible`.
    pub(crate) fn show(self, visible: &Visible, by: &By) -> bool {
        by.properties()
            .all(|property| self.are_shown(visible, property))
    }

    /// Whether what all of them that are seen have under `property` is
    /// `visible`.
    pub(crate) fn are_shown(self, visible: &Visible, property: PropertyId) -> bool {
        match self {
            Self::Nodes(label) => visible.nodes_show(label, property),
            Self::Edges(label) => visible.edge_shows(label, property),
        }
    }

    /// Whether whoever sees what is `visible` knows of them, and what some of them
    /// have under `property` if that is asked.
    pub(crate) fn are_told(self, visible: &Visible, property: Option<PropertyId>) -> bool {
        self.are_seen(visible)
            && property.is_none_or(|property| self.may_be_shown(visible, property))
    }

    /// Whether what some of them have there may be.
    pub(crate) fn may_be_shown(self, visible: &Visible, property: PropertyId) -> bool {
        match self {
            Self::Nodes(label) => visible.nodes_may_show(label, property),
            Self::Edges(label) => visible.edge_shows(label, property),
        }
    }
}
