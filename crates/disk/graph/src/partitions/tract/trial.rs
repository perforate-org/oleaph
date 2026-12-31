//! Whether changes to what vertices have of their own could be made, one after
//! another, found without making them.
//!
//! A copy to try them on shares its pages, but not all that is kept beside
//! them, and that grows with the graph. What a graph refuses goes by little:
//! the labels of the vertex, and the types of the properties.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::low_level::LowLevel;
use lara_graph::memory::Memory;
use lara_graph::{Error as GraphError, NodeLabel};

use crate::id::GlobalVertexId;
use crate::partitions::Error;
use crate::partitions::tract::contents::{Own, kept_as, node_labels, property_of, unreserved};
use crate::partitions::tract::names::{Here, View};
use crate::value::{AnyProperty, PropertyType, PropertyValue};

/// How many labels a graph keeps of a vertex.
const MOST_LABELS: usize = 2047;

/// A graph as changes tried on it would leave it, as far as they tell what it
/// refuses.
#[derive(Debug)]
pub(in crate::partitions) struct Trial<'a, M: Memory> {
    view: View<'a, M>,
    /// The types of the properties that a change gave one first.
    types: BTreeMap<AnyProperty, PropertyType>,
    /// The type of the value a vertex was given last, or none.
    values: BTreeMap<(GlobalVertexId, AnyProperty), Option<PropertyType>>,
    /// The labels of the vertices whose labels changed.
    labels: BTreeMap<GlobalVertexId, BTreeSet<NodeLabel>>,
}

impl<'a, M: Memory> Trial<'a, M> {
    /// On the graph that `view` shows.
    pub(in crate::partitions) const fn on(view: View<'a, M>) -> Self {
        Self {
            view,
            types: BTreeMap::new(),
            values: BTreeMap::new(),
            labels: BTreeMap::new(),
        }
    }

    /// Whether `change` could be made to `vertex`, which `is` there or is one
    /// just added, after those before it.
    ///
    /// # Errors
    ///
    /// What [`Own::make`] would say.
    pub(in crate::partitions) fn make(
        &mut self,
        vertex: GlobalVertexId,
        change: Own,
        is: Being,
    ) -> Result<(), Error> {
        let here = match is {
            Being::There => Some(self.view.here(vertex)?),
            Being::Added => None,
        };
        let refused = |source| {
            let vgp = vertex.vgp();
            Err(Error::Graph { vgp, source })
        };
        match change {
            Own::Set(property, value) => {
                let given = value.value_type();
                let of = self.typed(property, given)?;
                if of.width() != given.width() {
                    return refused(GraphError::WrongWidth);
                }
                if !of.reads_as(given) {
                    return refused(GraphError::WrongKind);
                }
                let _was = self.values.insert((vertex, property), Some(of));
            }
            Own::Unset(property, of) => {
                let was = self.value(vertex, property, here)?;
                if was.is_some_and(|was| !was.reads_as(of)) {
                    return refused(GraphError::WrongKind);
                }
                let _was = self.values.insert((vertex, property), None);
            }
            Own::Label(label) => {
                let label = unreserved(label)?;
                let labels = self.labels(vertex, here)?;
                if labels.len() >= MOST_LABELS && !labels.contains(&label) {
                    return refused(GraphError::TooManyLabels);
                }
                let _new: bool = labels.insert(label);
            }
            Own::Unlabel(label) => {
                let label = unreserved(label)?;
                let _had: bool = self.labels(vertex, here)?.remove(&label);
            }
        }
        Ok(())
    }

    /// The type that the graph keeps the values of `property` as, which is `of`
    /// from now on if it kept none before.
    fn typed(&mut self, property: AnyProperty, of: PropertyType) -> Result<PropertyType, Error> {
        let kept = kept_as(property)?;
        let graph = LowLevel::new(self.view.graph());
        let first = || {
            let width = graph.column_width(kept)?;
            PropertyType::sized(graph.column_kind(kept), usize::from(width)).ok()
        };
        let types = self.types.entry(property);
        Ok(*types.or_insert_with(|| first().unwrap_or(of)))
    }

    /// The type of what `vertex` has under `property`, if it has something.
    fn value(
        &self,
        vertex: GlobalVertexId,
        property: AnyProperty,
        here: Option<Here>,
    ) -> Result<Option<PropertyType>, Error> {
        if let Some(of) = self.values.get(&(vertex, property)) {
            return Ok(*of);
        }
        let Some(here) = here else {
            return Ok(None);
        };
        let value = property_of(self.view.graph(), here, property)?;
        Ok(value.as_ref().map(PropertyValue::value_type))
    }

    /// The labels of `vertex`, to change.
    fn labels(
        &mut self,
        vertex: GlobalVertexId,
        here: Option<Here>,
    ) -> Result<&mut BTreeSet<NodeLabel>, Error> {
        if !self.labels.contains_key(&vertex) {
            let there = here.map(|here| node_labels(self.view.graph(), here));
            let there = there.transpose()?.unwrap_or_default();
            let _none = self.labels.insert(vertex, there.into_iter().collect());
        }
        Ok(self.labels.entry(vertex).or_default())
    }
}

/// Whether a vertex is in the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::partitions) enum Being {
    /// It is, if it is anywhere.
    There,
    /// It is added by the part that is looked at.
    Added,
}

#[cfg(all(test, feature = "replica"))]
mod tests {
    use lara_graph::{EdgeLabel, NodeId, NodeLabel};
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::MOST_LABELS;
    use crate::change::Change;
    use crate::change::intents::EdgeIntents;
    use crate::id::{Ends, GlobalVertexId, Vgp};
    use crate::intent::EdgeIntent;
    use crate::partitions::{Error, GHOST, NONE_ADDED, Partitions};
    use crate::value::{AnyProperty, EdgeValue, PropertyValue};

    fn vertex(vgp: u32, node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node))
    }

    /// Three vertices in partition 1, and one in partition 2.
    fn base(before: &[Change]) -> Partitions {
        let mut base = Partitions::default();
        for vgp in [1, 1, 1, 2].map(Vgp::new) {
            let labels = vec![NodeLabel::new(1)];
            let _added = base.apply(&Change::AddNode { vgp, labels }).unwrap();
        }
        for change in before {
            // One refused leaves it as it was.
            let _made = base.apply(change);
        }
        base
    }

    /// What making `part` on a copy says: it adds its vertices, looks at its
    /// edges, and changes what vertices have.
    fn made(base: &Partitions, part: &EdgeIntents) -> Result<(), Error> {
        let mut copy = base.with_added(part)?;
        let edges: EdgeIntents = part.iter().copied().collect();
        copy.check_beside(&edges, [], &NONE_ADDED)?;
        let mut owned = part.owned();
        owned.try_for_each(|change| copy.apply(change).map(drop))
    }

    fn values() -> impl Strategy<Value = PropertyValue> {
        let of = [
            PropertyValue::of(&1_u32).unwrap(),
            PropertyValue::of(&1_u64).unwrap(),
            PropertyValue::of(&1.0_f64).unwrap(),
            PropertyValue::of(&[1_u8; 8]).unwrap(),
        ];
        prop::sample::select(of.to_vec())
    }

    /// Changes to vertices there, to be added, and that never are.
    fn owned() -> impl Strategy<Value = Change> {
        let property = prop_oneof![9 => 0..3_u16, 1 => Just(u16::MAX)];
        let label = prop_oneof![9 => 0..4_u16, 1 => Just(GHOST.id())];
        (vertices(), property, label, values(), 0..4_u8).prop_map(
            |(vertex, property, label, value, kind)| {
                let (property, label) = (AnyProperty::new(property), NodeLabel::new(label));
                match kind {
                    0 => Change::SetProperty {
                        vertex,
                        property,
                        value,
                    },
                    1 => Change::RemoveProperty {
                        vertex,
                        property,
                        of: value.value_type(),
                    },
                    2 => Change::AddNodeLabel { vertex, label },
                    _ => Change::RemoveNodeLabel { vertex, label },
                }
            },
        )
    }

    fn vertices() -> impl Strategy<Value = GlobalVertexId> {
        prop_oneof![
            30 => (0..6_u32).prop_map(|node| vertex(1, node)),
            10 => (0..2_u32).prop_map(|node| vertex(2, node)),
            1 => Just(vertex(3, 0)),
        ]
    }

    fn links() -> impl Strategy<Value = EdgeIntent> {
        let value = prop_oneof![
            Just(None),
            Just(Some(EdgeValue::of(&1_u32).unwrap())),
            Just(Some(EdgeValue::of(&1_u64).unwrap())),
        ];
        (vertices(), 0..2_u16, vertices(), value).prop_map(|(from, label, to, value)| {
            let ends = Ends::new(from, EdgeLabel::new(label), to);
            value.map_or_else(
                || EdgeIntent::link(ends),
                |value| EdgeIntent::link_with_value(ends, value),
            )
        })
    }

    proptest! {
        #[test]
        fn a_part_is_refused_as_making_it_would_be(
            before in vec(owned(), 0..8),
            added in 0..4_usize,
            wrong in prop::bool::weighted(0.1),
            changes in vec(owned(), 0..10),
            edges in vec(links(), 0..3),
        ) {
            let base = base(&before);
            let next = [vertex(1, 3), vertex(1, 4), vertex(2, 1), vertex(1, 5)];
            let mut part: EdgeIntents = edges.into_iter().collect();
            for vertex in next.into_iter().skip(usize::from(wrong)).take(added) {
                part = part.adding(vertex);
            }
            for change in &changes {
                part = part.owning(change).unwrap();
            }
            prop_assert_eq!(base.check_part(&part, []), made(&base, &part));
        }
    }

    #[test]
    fn a_vertex_takes_so_many_labels() {
        let (here, new) = (vertex(1, 0), vertex(1, 3));
        let base = base(&[]);
        for (of, more) in [(here, 1), (new, 0)] {
            let all = |labels: usize| {
                let part = EdgeIntents::NONE.adding(new);
                let labels = (0..labels).map(|label| u16::try_from(label).unwrap());
                let mut labels = labels.map(|label| Change::AddNodeLabel {
                    vertex: of,
                    label: NodeLabel::new(label.checked_mul(2).unwrap()),
                });
                labels.try_fold(part, |part, change| part.owning(&change))
            };
            let most = MOST_LABELS.checked_sub(more).unwrap();
            for labels in [most, most.checked_add(1).unwrap()] {
                let part = all(labels).unwrap();
                let checked = base.check_part(&part, []);
                assert_eq!(checked.is_ok(), labels == most, "{labels}");
                assert_eq!(checked, made(&base, &part));
            }
        }
    }

    #[test]
    fn a_vertex_added_has_the_room_of_one_with_no_edges() {
        let base = base(&[]);
        let link = |label| {
            let ends = Ends::new(vertex(1, 3), EdgeLabel::new(label), vertex(1, 0));
            EdgeIntent::link(ends)
        };
        // More than a ghost is sure to take.
        for labels in [600, 3000] {
            let edges: EdgeIntents = (0..labels).map(link).collect();
            let part = edges.adding(vertex(1, 3));
            let checked = base.check_part(&part, []);
            assert_eq!(checked, made(&base, &part), "{labels}");
        }
    }
}
