//! A change to what a vertex has of its own: a label, or a value of a
//! property.
//!
//! It lies in one partition whatever the vertex's edges lead to, so a
//! transaction across shards has it made whole on one of them.

use lara_graph::NodeLabel;

use crate::change::Change;
use crate::id::GlobalVertexId;
use crate::read::GraphRead;
use crate::value::PropertyType;

/// A [`Change`] to a label or a property of one vertex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OwnChange {
    vertex: GlobalVertexId,
    what: What,
    change: Change,
}

/// What of a vertex is changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum What {
    /// Whether it has the label.
    Label(u16),
    /// Its value of the property.
    Property(u16),
}

impl What {
    /// Whether `read`, of its vertex, finds it.
    pub(crate) fn is_told_by(self, read: &GraphRead) -> bool {
        match read {
            GraphRead::Property(_, property) => self == Self::Property(property.id()),
            GraphRead::Properties(_) => matches!(self, Self::Property(_)),
            GraphRead::Labels(_) => matches!(self, Self::Label(_)),
            GraphRead::Neighbors(_)
            | GraphRead::Edges(_)
            | GraphRead::Degree(_)
            | GraphRead::Between(_)
            | GraphRead::Incident(..)
            | GraphRead::Room(_) => false,
        }
    }
}

impl OwnChange {
    /// `change`, if it is one to what a vertex has of its own.
    #[must_use]
    pub(super) fn of(change: &Change) -> Option<Self> {
        let (vertex, of) = match change {
            Change::SetProperty {
                vertex, property, ..
            }
            | Change::RemoveProperty {
                vertex, property, ..
            } => (*vertex, What::Property(property.id())),
            Change::AddNodeLabel { vertex, label } | Change::RemoveNodeLabel { vertex, label } => {
                (*vertex, What::Label(label.id()))
            }
            Change::AddNode { .. }
            | Change::PlaceNode { .. }
            | Change::AddEdge(_)
            | Change::AddEdgeWithValue { .. }
            | Change::RemoveEdge(_)
            | Change::RemoveEdgeWithValue { .. }
            | Change::RemoveNode(_) => return None,
        };
        Some(Self {
            vertex,
            what: of,
            change: change.clone(),
        })
    }

    /// The vertex.
    #[must_use]
    pub(super) const fn vertex(&self) -> GlobalVertexId {
        self.vertex
    }

    /// The change, to make.
    #[must_use]
    pub(super) const fn change(&self) -> &Change {
        &self.change
    }

    /// The type it gives the values of its property in the vertex's
    /// partition, if it is the first to keep one there.
    const fn declares(&self) -> Option<PropertyType> {
        if let Change::SetProperty { value, .. } = &self.change {
            Some(value.value_type())
        } else {
            None
        }
    }

    /// Whether `other` is in its way until it is decided, or it in
    /// `other`'s: both change the same, or labels of one vertex, which has
    /// room for so many; or they give one property values of two types.
    pub(super) fn contends(&self, other: &Self) -> bool {
        let alike = match (self.what, other.what) {
            (What::Label(_), What::Label(_)) => true,
            (mine, theirs) => mine == theirs,
        };
        let types = self.declares().zip(other.declares());
        let clash = self.what == other.what
            && self.vertex.vgp() == other.vertex.vgp()
            && types.is_some_and(|(mine, theirs)| mine != theirs);
        clash || (alike && self.vertex == other.vertex)
    }

    /// Whether it gives or takes `label`.
    pub(super) fn is_of_label(&self, label: NodeLabel) -> bool {
        self.what == What::Label(label.id())
    }

    /// Whether `read` may find something else once it is made.
    pub(super) fn changes(&self, read: &GraphRead) -> bool {
        read.vertex() == Some(self.vertex) && self.what.is_told_by(read)
    }

    /// Appends the change as [`Change::encode`] writes it.
    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        // Only one with too many labels has no bytes, and it gives none.
        self.change.encode(out).unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{Direction, EdgeLabel, NodeId, NodeLabel};

    use super::OwnChange;
    use crate::change::Change;
    use crate::id::{GlobalVertexId, Vgp};
    use crate::read::{GraphRead, Neighbors};
    use crate::value::{AnyProperty, PropertyType, PropertyValue};

    fn vertex(vgp: u16, node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node))
    }

    fn own(change: &Change) -> OwnChange {
        OwnChange::of(change).unwrap()
    }

    fn set(vertex: GlobalVertexId, property: u16, value: PropertyValue) -> OwnChange {
        let property = AnyProperty::new(property);
        own(&Change::SetProperty {
            vertex,
            property,
            value,
        })
    }

    fn unset(vertex: GlobalVertexId, property: u16) -> OwnChange {
        let of = PropertyType::of::<u32>().unwrap();
        let property = AnyProperty::new(property);
        own(&Change::RemoveProperty {
            vertex,
            property,
            of,
        })
    }

    fn label(vertex: GlobalVertexId, label: u16) -> [OwnChange; 2] {
        let label = NodeLabel::new(label);
        [
            own(&Change::AddNodeLabel { vertex, label }),
            own(&Change::RemoveNodeLabel { vertex, label }),
        ]
    }

    fn number(value: u32) -> PropertyValue {
        PropertyValue::of(&value).unwrap()
    }

    #[test]
    fn changes_to_one_thing_contend() {
        let (here, beside, away) = (vertex(1, 0), vertex(1, 1), vertex(2, 0));
        let one = set(here, 3, number(1));
        let long = PropertyValue::of(&1_u64).unwrap();
        assert!(one.contends(&set(here, 3, number(1))), "the same");
        assert!(one.contends(&unset(here, 3)) && unset(here, 3).contends(&one));
        assert!(!one.contends(&set(here, 4, long)), "another property");
        assert!(!one.contends(&set(beside, 3, number(2))), "another vertex");
        assert!(one.contends(&set(beside, 3, long)), "of another type");
        assert!(!one.contends(&set(away, 3, long)), "in another partition");
        assert!(!one.contends(&unset(beside, 3)), "which gives no type");
        let [give, take] = label(here, 3);
        assert!(!one.contends(&give) && !give.contends(&one), "a label");
        for other in label(here, 3).iter().chain(&label(here, 4)) {
            assert!(give.contends(other) && take.contends(other));
        }
        assert!(!give.contends(&label(beside, 3)[0]));
    }

    #[test]
    fn a_read_of_what_it_changes_finds_something_else() {
        let (here, beside) = (vertex(1, 0), vertex(1, 1));
        let property = |of, id| GraphRead::Property(of, AnyProperty::new(id));
        let edges = Neighbors::new(here, EdgeLabel::new(3), Direction::Outgoing);
        let one = set(here, 3, number(1));
        assert!(one.changes(&property(here, 3)));
        assert!(one.changes(&GraphRead::Properties(here)));
        for read in [
            property(here, 4),
            property(beside, 3),
            GraphRead::Properties(beside),
            GraphRead::Labels(here),
            GraphRead::Degree(edges),
        ] {
            assert!(!one.changes(&read), "{read:?}");
        }
        let [give, _] = label(here, 3);
        assert!(give.changes(&GraphRead::Labels(here)));
        for read in [
            property(here, 3),
            GraphRead::Properties(here),
            GraphRead::Labels(beside),
        ] {
            assert!(!give.changes(&read), "{read:?}");
        }
    }

    #[test]
    fn only_changes_to_what_a_vertex_has_are_its_own() {
        let here = vertex(1, 0);
        for change in label(here, 3).iter().chain(&[set(here, 1, number(2))]) {
            assert_eq!(change.vertex(), here);
            assert_eq!(own(change.change()), *change);
        }
        assert_eq!(OwnChange::of(&Change::RemoveNode(here)), None);
    }
}
