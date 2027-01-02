//! What each part of a search says that it takes.

use std::collections::{BTreeSet, HashMap};

use super::all_lead;
use super::{ANY, Asked, At, Chosen, Edge, ONE, Own, Part, Parted, Side, Sought, Told};
use crate::parted::both::Both;
use crate::parted::known::Known;
use crate::parted::lattice::{Knot, Lattice, Step};
use crate::parted::left::Left;
use crate::parted::onward::Onward;
use crate::parted::part::Along;
use crate::parted::tally::Tally;

/// How many edges the ways have at least that are told how far they have to go.
const LONG: usize = 50;

#[test]
fn what_is_known_takes_what_was_asked_and_told() {
    let mut known = Known::<u8, usize, Own>::new();
    assert_eq!(known.bytes(), 0);
    let at = At::plain(Side::Begin, 0, 0);
    known.want(at.clone());
    assert_eq!(known.bytes(), size_of::<At<u8, Own>>());
    let edges: Vec<(usize, u8)> = (0..100).map(|edge| (edge, 1)).collect();
    let bytes = size_of_val(edges.as_slice());
    known.learn(HashMap::from([(at, edges)]), HashMap::new());
    assert!(known.bytes() > bytes, "{}", known.bytes());
}

#[test]
fn ways_take_their_knots_and_the_steps_between_them() {
    let mut lattice = Lattice::<usize>::new();
    assert_eq!(lattice.bytes(), 0);
    let first = lattice.tie(Vec::new());
    let steps: Vec<_> = (0..100).map(|edge| (first, Step::Edge(edge))).collect();
    let bytes = size_of::<(Knot, Step<usize>)>() * 100;
    let _last = lattice.tie(steps);
    assert!(lattice.bytes() > bytes, "{}", lattice.bytes());
}

#[test]
fn places_that_are_counted_take_how_far_along_they_are() {
    let along = Along::<Own>::begun();
    assert_eq!(along.bytes(), size_of::<Along<Own>>());
    let mut tally = Tally::<u8, Own>::new(Chosen::Ways(1));
    assert_eq!(tally.bytes(), 0);
    tally.add(0, &along, (1, 0));
    assert!(tally.bytes() > along.bytes(), "{}", tally.bytes());
}

#[test]
fn a_question_takes_what_is_kept_beside_itself() {
    let parts = [ONE.kept_until(1), ANY.ending(Told::Alike, Asked::Something)];
    let mut search = Parted::<u8, usize, Own>::new(parts, Sought::from(0, Chosen::Ways(1)));
    let plain: BTreeSet<_> = search.wanted().iter().map(At::beside).collect();
    assert_eq!(plain, [0].into());
    let lead = search.wanted().iter().map(|at| (at.clone(), vec![(0, 1)]));
    search.found(lead.collect(), HashMap::new());
    // What is read where the first part ends is kept.
    let ends = search.doubted().iter();
    let ends = ends.map(|at| (at.clone(), Own::Itself(at.vertex())));
    search.found(HashMap::new(), ends.collect());
    let asked = search.wanted().iter().chain(search.doubted());
    let kept: BTreeSet<_> = asked.map(At::beside).collect();
    assert_eq!(kept, [size_of::<(usize, Own)>()].into());
}

/// How far it is to where the ways end, once a search from both ends tells, and that search.
fn told(edges: &[Edge], parts: &[Part], ends: (u8, u8)) -> (Left<u8, Own>, Both<u8, Own>) {
    let mut known = Known::<u8, usize, Own>::new();
    let mut both = Both::new(parts, ends);
    for _ in 0..1_000 {
        if let Some(left) = both.go_on(&mut known) {
            return (left, both);
        }
        let wanted = known.wanted().iter();
        let lead = wanted.map(|at| (at.clone(), all_lead(edges, at)));
        let lead = lead.collect();
        known.learn(lead, HashMap::new());
    }
    panic!("it tells");
}

#[test]
fn a_search_from_both_ends_takes_its_places_and_so_does_what_it_tells() {
    // No way leads from 0 to 9, around which a part may go on for long. It goes on there, as
    // there is more around 0.
    let edges = [(0, 1, 0), (0, 2, 0), (1, 1, 0), (2, 2, 0), (9, 9, 0)];
    let (left, both) = told(&edges, &[Part::of(LONG, None)], (0, 9));
    let places = size_of::<(Along<Own>, usize)>() * LONG;
    assert!(left.bytes() > places, "{}", left.bytes());
    assert!(both.bytes() > 2 * places, "{}", both.bytes());
    assert_eq!(Left::<u8, Own>::nowhere(9).bytes(), 0);
}

#[test]
fn a_search_from_the_beginning_takes_where_it_begins() {
    let sought = Sought::from(0, Chosen::Ways(1));
    let onward = Onward::<u8, usize, Own>::new([ONE], sought, None);
    assert!(onward.bytes() > size_of::<Along<Own>>());
}
