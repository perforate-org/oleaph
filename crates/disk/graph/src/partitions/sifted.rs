//! The vertices with a label, but for those whose values rule them out.

use std::ops::ControlFlow;

use lara_graph::low_level::LowLevel;
use lara_graph::memory::Memory;
use lara_graph::{Graph, NodeId, NodeLabel};

use super::reads::{count_in, numbered};
use crate::id::{GlobalVertexId, Vgp, number};
use crate::partitions::contents::{kept_as, property_of};
use crate::value::Bounds;

/// So many vertices of a partition are looked at one by one: to go through a
/// column takes longer than that, however short it is.
const FEW: u64 = 48;

/// Nodes of a graph, a bit for each.
struct Nodes(Vec<u64>);

impl Nodes {
    /// None of the `count` nodes that there are.
    fn none_of(count: u32) -> Self {
        let (words, _) = place(NodeId::new(count));
        Self(vec![0; words.saturating_add(1)])
    }

    fn add(&mut self, node: NodeId) {
        let (word, bit) = place(node);
        if let Some(word) = self.0.get_mut(word) {
            *word |= bit;
        }
    }

    fn remove(&mut self, node: NodeId) {
        let (word, bit) = place(node);
        if let Some(word) = self.0.get_mut(word) {
            *word &= !bit;
        }
    }

    /// Them, ascending.
    fn each(&self) -> impl Iterator<Item = NodeId> {
        let words = (0_u32..).step_by(64).zip(&self.0);
        words.flat_map(|(first, word)| {
            let mut left = *word;
            (0..word.count_ones()).map(move |_| {
                let next = left.trailing_zeros();
                left &= left.wrapping_sub(1);
                NodeId::new(first.saturating_add(next))
            })
        })
    }
}

/// The word that has the bit of `node`, and that bit.
fn place(node: NodeId) -> (usize, u64) {
    let node = number(node);
    let word = usize::try_from(node >> 6).unwrap_or(usize::MAX);
    (word, 1 << (node & 63))
}

/// Adds to `listed` the vertices of `graph`, partition `vgp`'s, that carry
/// `label` and that `keeps` holds of, ascending, but for those that have a
/// value that one of `bounds` rules out.
pub(super) fn sifted_in<M: Memory>(
    graph: &Graph<M>,
    (vgp, label): (Vgp, NodeLabel),
    bounds: &[Bounds],
    keeps: impl Fn(GlobalVertexId) -> bool,
    listed: &mut Vec<GlobalVertexId>,
) {
    let count = count_in(graph, Some(label));
    // The label of ghosts, which are no vertices, counts none too.
    if count == 0 {
        return;
    }
    let low = LowLevel::new(graph);
    let named = |node| GlobalVertexId::new(vgp, node);
    if count <= FEW {
        let is_ruled_out = |vertex| {
            bounds.iter().any(|of| {
                let value = property_of(graph, vertex, of.property());
                matches!(value, Ok(Some(value)) if of.rule_out(&value))
            })
        };
        let _all = low.visit_nodes_with_label::<()>(label, None, |node| {
            let vertex = named(node);
            listed.extend((!is_ruled_out(vertex) && keeps(vertex)).then_some(vertex));
            ControlFlow::Continue(())
        });
        return;
    }
    let mut left = Nodes::none_of(numbered(graph));
    let _all = low.visit_nodes_with_label::<()>(label, None, |node| {
        left.add(node);
        ControlFlow::Continue(())
    });
    for of in bounds {
        let Ok(kept) = kept_as(of.property()) else {
            continue;
        };
        for (first, last) in of.others() {
            let ends = (first.bytes(), last.bytes());
            // A column that is not there, or is of other values, rules out none.
            let _done = low.visit_node_values_in::<_, ()>(kept, None, ends, |node, _| {
                left.remove(node);
                ControlFlow::Continue(())
            });
        }
    }
    listed.extend(left.each().map(named).filter(|vertex| keeps(*vertex)));
}

#[cfg(test)]
mod tests {
    use lara_graph::{NodeLabel, ValueKind};

    use super::*;
    use crate::change::Change;
    use crate::partitions::{Applied, GHOST, Partitions};
    use crate::value::{AnyProperty, PropertyValue};

    const LABEL: NodeLabel = NodeLabel::new(4);
    const AGE: AnyProperty = AnyProperty::new(6);
    const SIZE: AnyProperty = AnyProperty::new(7);

    fn value(value: u32) -> PropertyValue {
        PropertyValue::kept(ValueKind::RawBytes, &value.to_be_bytes()).unwrap()
    }

    fn between(property: AnyProperty, low: u32, high: u32) -> Bounds {
        Bounds::new(property, value(low), value(high))
    }

    /// As many vertices as `count`: every third has no label, every fifth no
    /// age, and the others that of their place; no one has a size.
    fn aged(count: u32) -> Partitions {
        let mut graph = Partitions::default();
        for place in 0..count {
            let labels = (place % 3 != 0).then_some(LABEL).into_iter().collect();
            let vgp = Vgp::new(2);
            let added = graph.apply(&Change::AddNode { vgp, labels }).unwrap();
            let Applied::Added(vertex) = added else {
                panic!("{added:?}");
            };
            if place % 5 != 0 {
                let set = Change::SetProperty {
                    vertex,
                    property: AGE,
                    value: value(place),
                };
                let _set = graph.apply(&set).unwrap();
            }
        }
        graph
    }

    #[test]
    fn few_and_many_are_sifted_alike() {
        // Two of three carry the label, so 72 have the most that are few.
        assert_eq!(FEW, 48);
        for count in [9, 72, 75, 1000] {
            let graph = aged(count);
            let sifted = |bounds: &[Bounds]| {
                let listed = graph.sifted(LABEL, bounds, |vertex| number(vertex.node()) != 7);
                let listed = listed.into_iter();
                listed
                    .map(|vertex| number(vertex.node()))
                    .collect::<Vec<_>>()
            };
            let there = |is: &dyn Fn(u32) -> bool| {
                let all = (0..count).filter(|place| place % 3 != 0 && *place != 7);
                all.filter(|place| place % 5 == 0 || is(*place))
                    .collect::<Vec<_>>()
            };
            assert_eq!(sifted(&[]), there(&|_| true), "{count}");
            let last = count - 3;
            let middle = between(AGE, 2, last);
            assert_eq!(sifted(&[middle]), there(&|age| (2..=last).contains(&age)));
            let both = [between(AGE, 0, last), between(AGE, 4, u32::MAX)];
            assert_eq!(sifted(&both), there(&|age| (4..=last).contains(&age)));
            assert_eq!(sifted(&[between(AGE, 1, 0)]), there(&|_| false));
            assert_eq!(sifted(&[between(SIZE, 1, 0)]), there(&|_| true));
            let wide = PropertyValue::kept(ValueKind::RawBytes, &[0; 8]).unwrap();
            assert_eq!(sifted(&[Bounds::new(AGE, wide, wide)]), there(&|_| true));
            assert_eq!(graph.sifted(GHOST, &[], |_| true), []);
        }
    }
}
