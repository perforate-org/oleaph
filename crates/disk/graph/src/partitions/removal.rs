//! What goes with a vertex as it is removed: its labels, its properties and
//! every edge at it, each at both its ends.

use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_codec::{DecodeError, Reader};

use crate::id::{Ends, GlobalVertexId, Step, Vgp};
use crate::intent::EdgeIntent;
use crate::value::{AnyProperty, EdgeValue, PropertyValue};

/// An edge as one of its ends sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Side {
    label: EdgeLabel,
    direction: Direction,
    other: GlobalVertexId,
    value: Option<EdgeValue>,
}

impl Side {
    /// An edge of `label` to or from `other`, which carries nothing told.
    pub(super) const fn new(label: EdgeLabel, direction: Direction, other: GlobalVertexId) -> Self {
        Self {
            label,
            direction,
            other,
            value: None,
        }
    }

    /// The edge, which carries `value`.
    pub(super) const fn carrying(self, value: Option<EdgeValue>) -> Self {
        Self { value, ..self }
    }

    /// The edge of `intent`, which carries `value`, as each of its ends held
    /// here sees it.
    pub(crate) fn of(
        intent: &EdgeIntent,
        value: Option<EdgeValue>,
    ) -> impl Iterator<Item = (GlobalVertexId, Self)> + use<> {
        let ends = intent.ends();
        let side = |direction, other| Self {
            label: ends.label(),
            direction,
            other,
            value,
        };
        let from = (ends.from(), side(Direction::Outgoing, ends.to()));
        let to = (ends.to(), side(Direction::Incoming, ends.from()));
        let [leaves, enters] = intent.holds();
        let from = leaves.then_some(from);
        from.into_iter().chain(enters.then_some(to))
    }

    /// Appends it: how it goes, its other end, and what it carries if it
    /// does.
    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        Step::new(self.label, self.direction).encode(out);
        out.extend_from_slice(&self.other.to_bits().to_le_bytes());
        if let Some(value) = self.value {
            value.encode(out);
        }
    }

    /// Reads all that is left of `reader` as [`Self::encode`] wrote it.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let step = Step::decode(reader)?;
        let other = GlobalVertexId::decode(reader)?;
        let side = Self::new(step.label(), step.direction(), other);
        // It is the last, and is left out where it carries nothing.
        Ok(side.carrying(EdgeValue::decode(reader).ok()))
    }

    /// Whether the edge is of `label` and goes in `direction`.
    pub(crate) fn goes(&self, label: EdgeLabel, direction: Direction) -> bool {
        self.label == label && self.direction == direction
    }

    /// Whether this end, `vertex`, tells of the edge first: of a loop, whose
    /// ends are both, the one it leaves does.
    pub(crate) fn is_first(&self, vertex: GlobalVertexId) -> bool {
        self.other != vertex || self.direction != Direction::Incoming
    }

    /// The edge, whose one end is `vertex`.
    pub(crate) const fn ends(&self, vertex: GlobalVertexId) -> Ends {
        match self.direction {
            Direction::Outgoing | Direction::Undirected => {
                Ends::new(vertex, self.label, self.other)
            }
            Direction::Incoming => Ends::new(self.other, self.label, vertex),
        }
    }

    /// The vertex at its other end.
    pub(crate) const fn other(&self) -> GlobalVertexId {
        self.other
    }

    /// What it carries.
    pub(crate) const fn value(&self) -> Option<EdgeValue> {
        self.value
    }

    /// The other end, and the edge as that sees it, whose one end here is
    /// `vertex`.
    pub(super) const fn mirrored(self, vertex: GlobalVertexId) -> (GlobalVertexId, Self) {
        let direction = match self.direction {
            Direction::Outgoing => Direction::Incoming,
            Direction::Incoming => Direction::Outgoing,
            Direction::Undirected => Direction::Undirected,
        };
        let mirrored = Self {
            direction,
            other: vertex,
            ..self
        };
        (self.other, mirrored)
    }
}

/// What went from the partitions held here with a vertex, for
/// [`Past`](crate::Past) to show it still.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Vanished {
    lost: Vec<(GlobalVertexId, Lost)>,
    /// The partitions changed.
    vgps: Vec<Vgp>,
}

/// What a vertex lost, the one removed or a neighbor of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lost {
    /// An edge.
    Edge(Side),
    /// A label.
    Label(NodeLabel),
    /// What it had under a property.
    Value(AnyProperty, PropertyValue),
    /// Itself, the last of all.
    Vertex,
}

impl Vanished {
    /// Notes what the vertices of `vgp` lost.
    pub(super) fn add(&mut self, vgp: Vgp, lost: Vec<(GlobalVertexId, Lost)>) {
        self.lost.extend(lost);
        self.vgps.push(vgp);
    }

    /// What each vertex held here lost.
    pub(crate) fn lost(&self) -> impl Iterator<Item = &(GlobalVertexId, Lost)> {
        self.lost.iter()
    }

    /// The partitions changed, ascending.
    pub(crate) fn vgps(&self) -> impl Iterator<Item = Vgp> + '_ {
        self.vgps.iter().copied()
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;

    use super::*;

    #[test]
    fn a_loop_is_told_of_by_the_end_it_leaves() {
        let [here, there] = [1, 2].map(|vgp| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(0)));
        let first =
            |direction, other| Side::new(EdgeLabel::new(1), direction, other).is_first(here);
        assert!(first(Direction::Outgoing, here), "a loop, as it leaves");
        assert!(!first(Direction::Incoming, here), "a loop, as it enters");
        assert!(first(Direction::Outgoing, there), "to another");
        assert!(first(Direction::Incoming, there), "from another");
    }
}
