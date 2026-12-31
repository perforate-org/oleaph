//! The vertices with a label, but for those whose values rule them out.

use std::ops::ControlFlow;

use lara_graph::low_level::LowLevel;
use lara_graph::memory::Memory;
use lara_graph::{NodeId, NodeLabel};

use super::GHOST;
use super::reads::with_label;
use super::tract::contents::{kept_as, property_of};
use super::tract::names::View;
use crate::id::{GlobalVertexId, number};
use crate::value::Bounds;

/// So many vertices are always few.
const FEW: u32 = 48;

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

/// Whether so few vertices, `count` of the `all` nodes of a graph, are looked
/// at one by one: to go through a column takes longer than that.
fn are_few(count: u32, all: u32) -> bool {
    count <= FEW.max(all >> 4)
}

/// Adds to `listed` the vertices that live in `view`, carry `label` and that
/// `keeps` holds of, in no order, but for those that have a value that one of
/// `bounds` rules out.
pub(super) fn sifted_in<M: Memory>(
    view: View<'_, M>,
    label: NodeLabel,
    bounds: &[Bounds],
    keeps: impl Fn(GlobalVertexId) -> bool,
    listed: &mut Vec<GlobalVertexId>,
) {
    // Those that carry it are no vertices.
    if label == GHOST {
        return;
    }
    let graph = view.graph();
    let all = u32::try_from(graph.node_count()).unwrap_or(u32::MAX);
    if are_few(graph.node_label_count(label), all) {
        let is_ruled_out = |vertex| {
            bounds.iter().any(|of| {
                let value = view.here(vertex);
                let value = value.and_then(|at| property_of(graph, at, of.property()));
                matches!(value, Ok(Some(value)) if of.rule_out(&value))
            })
        };
        let few = with_label(view, label).into_iter();
        listed.extend(few.filter(|vertex| !is_ruled_out(*vertex) && keeps(*vertex)));
        return;
    }
    let low = LowLevel::new(graph);
    let mut left = Nodes::none_of(all);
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
    let vertices = left.each().filter_map(|node| view.vertex(node).ok());
    // Some may have gone with another tract.
    let here = vertices.filter(|vertex| view.tract().contains(vertex.vgp()));
    listed.extend(here.filter(|vertex| keeps(*vertex)));
}

#[cfg(test)]
mod tests {
    use lara_graph::{NodeLabel, ValueKind};

    use super::*;
    use crate::change::Change;
    use crate::id::Vgp;
    use crate::partitions::{Applied, Partitions};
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

    /// As many vertices in each of `vgps` as `count`, by turns: every third
    /// has no label, every fifth no age, and the others that of their place; no
    /// one has a size.
    fn aged(count: u32, vgps: &[Vgp]) -> Partitions {
        let mut graph = Partitions::default();
        let places = (0..count).flat_map(|place| vgps.iter().map(move |vgp| (place, *vgp)));
        for (place, vgp) in places {
            let labels = (place % 3 != 0).then_some(LABEL).into_iter().collect();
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
        for count in [9, 72, 75, 1000] {
            let graph = aged(count, &[Vgp::new(2)]);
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
            let told = between(AGE, 1, 0).among(value(2), value(last));
            let untold = there(&|age| !(2..=last).contains(&age));
            assert_eq!(sifted(&[told]), untold, "nothing is said of these");
            assert_eq!(sifted(&[between(SIZE, 1, 0)]), there(&|_| true));
            let wide = PropertyValue::kept(ValueKind::RawBytes, &[0; 8]).unwrap();
            assert_eq!(sifted(&[Bounds::new(AGE, wide, wide)]), there(&|_| true));
            assert_eq!(graph.sifted(GHOST, &[], |_| true), []);
        }
    }

    #[test]
    fn few_are_so_beside_the_others() {
        assert!(are_few(0, 0));
        assert!(are_few(48, 48) && !are_few(49, 49));
        assert!(are_few(100, 1600) && !are_few(100, 1599));
    }

    #[test]
    fn half_of_a_graph_sifts_its_own_vertices() {
        let vgps = [2, 9].map(Vgp::new);
        let mut graph = aged(300, &vgps);
        let bounds = [between(AGE, 100, 200)];
        let sifted = |half: &Partitions| {
            let mut listed = half.sifted(LABEL, &bounds, |_| true);
            listed.sort_unstable();
            listed
        };
        let whole = sifted(&graph);
        let other = graph.split_off(vgps[1]).unwrap();
        let halves = [&graph, &other].map(sifted);
        for (half, vgp) in halves.iter().zip(vgps) {
            assert!(half.len() > 60 && half.iter().all(|vertex| vertex.vgp() == vgp));
        }
        assert_eq!(halves.concat(), whole);
    }
}
