//! Rows that take a step together come to the same as one by one.

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::sync::Mutex;

use futures_util::FutureExt as _;
use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_graph::{
    Applied, Ask, Change, Ends, GlobalVertexId, GraphRead, Partitions, Refusal, SharedMemory, Vgp,
};

use super::{Doubted, Placed, Stage, Standing, Unmoved, Way};
use crate::catalog::index::entry::Stretch;
use crate::catalog::layout::Layouts;
use crate::plan::{Along, Hop, Landing, Reach, Slot, Step, Taken};
use crate::row::Row;
use crate::row::element::Element;
use crate::run::Run;
use crate::run::graph::{Graph, Listing, Page, Paged, RecordOf};
use crate::spread::Apart;

const HERE: Vgp = Vgp::new(1);
const THERE: Vgp = Vgp::new(2);
const LABEL: EdgeLabel = EdgeLabel::new(0x8000);

/// Whether a part of a graph says what it does not have before it is
/// asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tells {
    Sooner,
    Later,
}

/// A graph of which the partition `HERE` is at hand, and how many
/// vertices were asked for their edges together, time after time.
struct Near {
    partitions: Partitions<SharedMemory>,
    tells: Tells,
    asked: Mutex<Vec<usize>>,
}

impl Near {
    fn new(tells: Tells) -> Self {
        let mut partitions = Partitions::default();
        for vgp in [HERE, THERE] {
            partitions.hold_new(vgp).unwrap();
        }
        let asked = Mutex::default();
        Self {
            partitions,
            tells,
            asked,
        }
    }

    fn add(&mut self, vgp: Vgp) -> GlobalVertexId {
        let labels = Vec::new();
        let added = self.partitions.apply(&Change::AddNode { vgp, labels });
        let Applied::Added(vertex) = added.unwrap() else {
            panic!("a node is added")
        };
        vertex
    }

    fn link(&mut self, from: GlobalVertexId, to: GlobalVertexId) {
        let ends = Ends::new(from, LABEL, to);
        let _applied = self.partitions.apply(&Change::AddEdge(ends)).unwrap();
    }

    /// As many vertices as `count`, each with edges to the first `degree`.
    fn many(&mut self, count: usize, degree: usize) -> Vec<GlobalVertexId> {
        let all: Vec<_> = (0..count).map(|_| self.add(HERE)).collect();
        for from in &all {
            for to in all.iter().take(degree) {
                self.link(*from, *to);
            }
        }
        all
    }

    /// What was asked for since this was last told.
    fn told(&self) -> Vec<usize> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

impl Graph for Near {
    type Error = Apart<Infallible>;

    fn has(&self, vgp: Vgp) -> bool {
        self.tells == Tells::Later || vgp == HERE
    }

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Self::Error> {
        if let Some(GraphRead::Neighbors(_)) = asks.first().map(|ask| ask.read()) {
            self.asked.lock().unwrap().push(asks.len());
        }
        if let Some(vgp) = asks
            .iter()
            .map(|ask| ask.read().vgp())
            .find(|vgp| *vgp != HERE)
        {
            return Err(Apart::Elsewhere(vgp));
        }
        let found = asks.iter().map(|ask| {
            let found = self.partitions.read(&ask.read())?;
            Ok(A::found(found).unwrap())
        });
        Ok(found.collect())
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Self::Error> {
        Ok(vec![None; records.len()])
    }

    async fn vertices(&self, _: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Self::Error> {
        Err(Apart::Everywhere)
    }

    async fn listing(&self, _: &[Stretch]) -> Result<Listing, Self::Error> {
        Err(Apart::Everywhere)
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Self::Error> {
        if pages.is_empty() {
            return Ok(Vec::new());
        }
        Err(Apart::Everywhere)
    }
}

/// The place of the vertex that a path comes to after so many hops.
fn slot(at: usize) -> Slot {
    (0..at).fold(Slot::FIRST, |slot, _| slot.next())
}

/// The steps of a path of so many hops.
fn hops(count: usize) -> Vec<Step> {
    let hop = |at| Hop {
        from: slot(at),
        to: Landing::Fill(slot(at).next()),
        edge: None,
        along: Along::Out,
        taken: Taken::Of(LABEL),
        reach: Reach::One,
    };
    (0..count).map(hop).map(Step::Hop).collect()
}

/// The row of a path along `vertices`.
fn path(vertices: &[GlobalVertexId]) -> Row {
    let nodes = vertices.iter().map(|vertex| Element::Node(*vertex));
    Row::of((0..).map(slot).zip(nodes.map(Element::into_value)))
}

fn begun(starts: &[GlobalVertexId], unmoved: Unmoved) -> Way {
    let rows = starts.iter().map(|start| Placed::new(0, path(&[*start])));
    Way::new(rows.collect(), unmoved)
}

/// Takes `way` on for `most`.
fn go(way: &mut Way, near: &Near, steps: &[Step], most: usize) -> Stage {
    doubting(way, near, steps, (most, BTreeSet::new))
}

/// As [`go`], where `near` took the vertices that `doubted` says for seen.
fn doubting(
    way: &mut Way,
    near: &Near,
    steps: &[Step],
    (most, doubted): (usize, impl Doubted),
) -> Stage {
    let run = Run::new(near, Layouts::default());
    let Ok(stage) = way.go((run, doubted), steps, most).now_or_never().unwrap();
    stage
}

/// Where the rows of `way` came to: what each waits for, and its path.
fn ends(way: Way, steps: &[Step]) -> Vec<(Standing, Row)> {
    let rows = way.finish(steps).rows.into_iter();
    rows.map(|(standing, placed)| (standing, placed.row))
        .collect()
}

#[test]
fn rows_at_one_step_take_it_together_and_stay_in_order() {
    let mut near = Near::new(Tells::Sooner);
    let all = near.many(5, 2);
    let steps = hops(2);
    let mut way = begun(&all, Unmoved::Sent);
    assert_eq!(go(&mut way, &near, &steps, usize::MAX), Stage::Over);
    assert_eq!(near.told(), [5, 2]);
    let paths = all.iter().flat_map(|a| {
        let next = [
            [all[0], all[0]],
            [all[0], all[1]],
            [all[1], all[0]],
            [all[1], all[1]],
        ];
        next.map(|[b, c]| (Standing::Done, path(&[*a, b, c])))
    });
    assert_eq!(ends(way, &steps), paths.collect::<Vec<_>>());
}

/// What becomes of `starts`, whose vertices have edges to the first `degree`
/// of `all`, by one hop.
fn led(starts: &[GlobalVertexId], all: &[GlobalVertexId], degree: usize) -> Vec<(Standing, Row)> {
    let ends = |start| all.iter().take(degree).map(move |end| [start, *end]);
    let paths = starts.iter().copied().flat_map(ends);
    paths.map(|both| (Standing::Done, path(&both))).collect()
}

#[test]
fn a_pause_comes_after_as_many_steps_and_rows_as_were_asked_for() {
    let mut near = Near::new(Tells::Sooner);
    let all = near.many(5, 1);
    let steps = hops(1);
    let mut way = begun(&all, Unmoved::Sent);
    assert_eq!(go(&mut way, &near, &steps, 2), Stage::Paused);
    assert_eq!(near.told(), [2]);
    // One takes the step and makes a row, and so does another.
    assert_eq!(go(&mut way, &near, &steps, 3), Stage::Paused);
    assert_eq!(near.told(), [3]);
    assert_eq!(go(&mut way, &near, &steps, 1), Stage::Over);
    assert_eq!(near.told(), [0; 0]);
    assert_eq!(ends(way, &steps), led(&all, &all, 1));
}

#[test]
fn a_step_that_makes_many_rows_is_taken_by_fewer_together() {
    let one_by_one = [vec![128], vec![1; 82], vec![48]].concat();
    let just_past = [vec![128], vec![1; 65], vec![64, 1]].concat();
    for (degree, asked) in [
        (1, vec![128, 2]),
        // As many rows as they are to make.
        (64, vec![128, 2]),
        // Too many, so they go one by one until they made more than that.
        (100, one_by_one),
        (128, just_past),
    ] {
        let mut near = Near::new(Tells::Sooner);
        let all = near.many(130, degree);
        let steps = hops(1);
        let mut way = begun(&all, Unmoved::Sent);
        assert_eq!(go(&mut way, &near, &steps, usize::MAX), Stage::Over);
        assert_eq!(near.told(), asked, "{degree} edges each");
        assert!(ends(way, &steps) == led(&all, &all, degree), "{degree}");
    }
}

#[test]
fn how_many_go_together_is_by_what_each_made_before() {
    let mut near = Near::new(Tells::Sooner);
    let all = near.many(300, 100);
    let steps = hops(1);
    let mut way = begun(&all, Unmoved::Sent);
    assert_eq!(go(&mut way, &near, &steps, usize::MAX), Stage::Over);
    let asked = [vec![128], vec![1; 82], vec![81, 81, 56]].concat();
    assert_eq!(near.told(), asked);
    assert_eq!(ends(way, &steps), led(&all, &all, 100));
}

#[test]
fn a_row_that_makes_very_many_by_itself_takes_its_step_once() {
    let mut near = Near::new(Tells::Sooner);
    let hub = near.add(HERE);
    for _ in 0..=1 << 13 {
        near.link(hub, hub);
    }
    let steps = hops(1);
    let mut way = begun(&[hub], Unmoved::Sent);
    assert_eq!(go(&mut way, &near, &steps, usize::MAX), Stage::Over);
    assert_eq!(near.told(), [1]);
    assert_eq!(ends(way, &steps).len(), (1 << 13) + 1);
}

#[test]
fn a_row_that_is_known_to_lead_elsewhere_does_not_stop_others() {
    let mut near = Near::new(Tells::Sooner);
    let all = near.many(3, 1);
    let there = near.add(THERE);
    let steps = hops(1);
    let starts = [all[0], there, all[1], all[2]];
    for (unmoved, waits) in [
        (Unmoved::Sent, Standing::Wanting(THERE)),
        (Unmoved::Torn, Standing::Whole),
    ] {
        let mut way = begun(&starts, unmoved);
        assert_eq!(go(&mut way, &near, &steps, usize::MAX), Stage::Over);
        assert_eq!(near.told(), [1, 1, 2]);
        let mut wanted = led(&all, &all, 1);
        wanted.push((waits, path(&[there])));
        assert_eq!(ends(way, &steps), wanted);
    }
}

#[test]
fn rows_that_cannot_go_together_go_one_by_one_and_then_others_together_again() {
    let mut near = Near::new(Tells::Later);
    let all = near.many(129, 1);
    let there = near.add(THERE);
    let steps = hops(1);
    let starts: Vec<_> = all
        .iter()
        .take(1)
        .chain([&there])
        .chain(&all[1..])
        .copied()
        .collect();
    for (unmoved, waits) in [
        (Unmoved::Sent, Standing::Wanting(THERE)),
        (Unmoved::Torn, Standing::Whole),
    ] {
        let mut way = begun(&starts, unmoved);
        assert_eq!(go(&mut way, &near, &steps, usize::MAX), Stage::Over);
        let mut asked = vec![1; 130];
        (asked[0], asked[129]) = (128, 2);
        assert_eq!(near.told(), asked);
        let mut wanted = led(&all, &all, 1);
        wanted.push((waits, path(&[there])));
        assert_eq!(ends(way, &steps), wanted);
    }
}

#[test]
fn a_row_that_took_no_step_yet_does_not_go_with_one_that_did() {
    let mut near = Near::new(Tells::Later);
    let [here, there] = [HERE, THERE].map(|vgp| near.add(vgp));
    near.link(here, there);
    let steps = hops(2);
    let rows = vec![
        Placed::new(0, path(&[here])),
        Placed::new(1, path(&[here, there])),
    ];
    let mut way = Way::new(rows, Unmoved::Torn);
    assert_eq!(go(&mut way, &near, &steps, usize::MAX), Stage::Over);
    assert_eq!(near.told(), [1, 1, 1]);
    let row = path(&[here, there]);
    let wanted = [
        (Standing::Wanting(THERE), row.clone()),
        (Standing::Whole, row),
    ];
    assert_eq!(ends(way, &steps), wanted);
}

#[test]
fn of_rows_made_together_those_that_came_to_a_doubted_vertex_owe_a_look() {
    let mut near = Near::new(Tells::Sooner);
    let all = near.many(2, 1);
    let there = near.add(THERE);
    for from in &all {
        near.link(*from, there);
    }
    let steps = hops(1);
    let mut way = begun(&all, Unmoved::Torn);
    let doubted = || BTreeSet::from([there]);
    let stage = doubting(&mut way, &near, &steps, (usize::MAX, doubted));
    assert_eq!((stage, near.told()), (Stage::Over, vec![2]));
    let came = way.finish(&steps).rows.into_iter();
    let came: Vec<_> = came.map(|(waits, placed)| (waits, placed.owes)).collect();
    let owing = (Standing::Wanting(THERE), Some(there));
    assert_eq!(came, [[(Standing::Done, None); 2], [owing; 2]].concat());
}

#[test]
fn what_one_row_cannot_say_that_it_owes_does_not_stop_others() {
    let mut near = Near::new(Tells::Sooner);
    let all = near.many(3, 0);
    // What is doubted for all of them together, and then for each.
    let doubts = Mutex::new(vec![false, true, false, true]);
    let doubted = || {
        let is_doubted = doubts.lock().unwrap().pop().unwrap();
        all.first()
            .copied()
            .filter(|_| is_doubted)
            .into_iter()
            .collect()
    };
    let steps = [Step::Filter(Vec::new())];
    let mut way = begun(&all, Unmoved::Sent);
    let stage = doubting(&mut way, &near, &steps, (usize::MAX, doubted));
    assert_eq!(stage, Stage::Over);
    let wanted = [
        (Standing::Done, all[0]),
        (Standing::Done, all[2]),
        (Standing::Whole, all[1]),
    ];
    let wanted = wanted.map(|(waits, vertex)| (waits, path(&[vertex])));
    assert_eq!(ends(way, &steps), wanted);
}

#[test]
fn a_row_that_owes_a_look_takes_no_step_with_others_before() {
    let mut near = Near::new(Tells::Sooner);
    let all = near.many(3, 1);
    let there = near.add(THERE);
    let gone = GlobalVertexId::from_bits(all[2].to_bits() + 9).unwrap();
    let steps = hops(1);
    let owing = |start: GlobalVertexId, owes| Placed {
        owes: Some(owes),
        ..Placed::new(0, path(&[start]))
    };
    for (unmoved, waits) in [
        (Unmoved::Sent, Standing::Wanting(THERE)),
        (Unmoved::Torn, Standing::Whole),
    ] {
        let rows = vec![
            Placed::new(0, path(&[all[0]])),
            owing(all[1], all[1]),
            owing(gone, gone),
            owing(there, there),
            Placed::new(0, path(&[all[2]])),
        ];
        let mut way = Way::new(rows, unmoved);
        // Each step, each row made and each look counts.
        assert_eq!(go(&mut way, &near, &steps, 2), Stage::Paused);
        assert_eq!(near.told(), [1]);
        assert_eq!(go(&mut way, &near, &steps, 1), Stage::Paused);
        assert_eq!(near.told(), [0; 0]);
        assert_eq!(go(&mut way, &near, &steps, usize::MAX), Stage::Over);
        assert_eq!(near.told(), [1, 1]);
        let mut wanted = led(&all, &all, 1);
        wanted.push((waits, path(&[there])));
        assert_eq!(ends(way, &steps), wanted);
    }
}
