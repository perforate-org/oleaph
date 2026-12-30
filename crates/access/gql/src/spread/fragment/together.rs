//! Rows that take a step together come to the same as one by one.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::iter::once;
use std::sync::{Arc, Mutex};

use futures_util::FutureExt as _;
use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_graph::{
    Applied, Ask, Change, Ends, GlobalVertexId, GraphRead, Partitions, Refusal, SharedMemory, Vgp,
};

use super::{Briefing, Doubted, Placed, Stage, Standing, Unmoved, Way};
use crate::catalog::index::entry::Stretch;
use crate::catalog::layout::Layouts;
use crate::plan::{Along, Closing, Hop, Landing, Reach, Slot, Step, Taken};
use crate::row::Row;
use crate::row::element::Element;
use crate::run::Run;
use crate::run::facts::afar::{Afar, MOST_FOR_A_ROW, Side};
use crate::run::facts::changed::new_vertex;
use crate::run::graph::{Distance, Graph, Listing, Page, Paged, RecordOf};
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
    /// The edges that were looked for between two vertices.
    sought: Mutex<Vec<Ends>>,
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
            sought: Mutex::default(),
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

    const DISTANCE: Distance = Distance::Near;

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
        let sought = asks.iter().filter_map(|ask| {
            if let GraphRead::Between(ends) = ask.read() {
                Some(ends)
            } else {
                None
            }
        });
        // Those of other forms are looked for too.
        let sought = sought.filter(|ends| ends.label() == LABEL);
        self.sought.lock().unwrap().extend(sought);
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
        closing: Vec::new(),
        toward: None,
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
    let rows = way.finish(steps).into_iter();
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
    let came = way.finish(&steps).into_iter();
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

/// The steps from the edge in the first two places to a third vertex, and
/// back from there `along` to the first.
fn circle(back: Along) -> Vec<Step> {
    let wanted = Closing {
        with: slot(0),
        along: back.back(),
        label: LABEL,
    };
    let hop = |from, to, along, closing| Hop {
        from: slot(from),
        to,
        edge: None,
        along,
        taken: Taken::Of(LABEL),
        reach: Reach::One,
        closing,
        toward: None,
    };
    vec![
        Step::Hop(hop(1, Landing::Fill(slot(2)), Along::Out, vec![wanted])),
        Step::Hop(hop(2, Landing::Meet(slot(0)), back, Vec::new())),
    ]
}

/// Where the edges of `starts` come to by `steps`, and between which vertices
/// an edge was looked for.
fn closed(near: &Near, starts: &[[GlobalVertexId; 2]], steps: &[Step]) -> (Vec<Row>, Vec<Ends>) {
    let rows = starts.iter().map(|start| Placed::new(0, path(start)));
    let mut way = Way::new(rows.collect(), Unmoved::Sent);
    assert_eq!(go(&mut way, near, steps, usize::MAX), Stage::Over);
    let ends = ends(way, steps).into_iter().map(|(waits, row)| {
        assert_eq!(waits, Standing::Done);
        row
    });
    let sought = std::mem::take(&mut *near.sought.lock().unwrap());
    (ends.collect(), sought)
}

#[test]
fn a_hop_leads_only_where_the_next_ones_find_the_edge_that_they_want() {
    let mut near = Near::new(Tells::Sooner);
    let all = near.many(6, 0);
    let [first, second, back, on, both, _] = all[..] else {
        panic!("there are six")
    };
    for end in [back, on, both] {
        near.link(second, end);
    }
    for end in [back, both] {
        near.link(end, first);
    }
    for end in [on, both] {
        near.link(first, end);
    }
    let (rows, sought) = closed(&near, &[[first, second]], &circle(Along::Out));
    assert_eq!(rows, [back, both].map(|end| path(&[first, second, end])));
    assert_eq!(sought, [back, both].map(|end| Ends::new(end, LABEL, first)));
    // Edges taken the other way are not looked for one by one.
    for (along, wanted) in [
        (Along::In, vec![on, both]),
        (Along::Either, vec![back, on, both, both]),
    ] {
        let _before = near.told();
        let (found, _) = closed(&near, &[[first, second]], &circle(along));
        let wanted = wanted.iter().map(|end| path(&[first, second, *end]));
        assert_eq!(found, wanted.collect::<Vec<_>>());
        // The edges of the second vertex, those of the first, and of the ends
        // that are left.
        let asked: usize = near.told().iter().sum();
        let sides = if along == Along::Either { 2 } else { 1 };
        assert_eq!(asked, 1 + sides + sides * (sides + 1), "{along:?}");
    }
}

#[test]
fn the_edges_of_a_vertex_are_read_if_they_are_few_for_the_places_led_to() {
    // Two rows lead to three places each, one of which has the edge.
    for (more, is_read) in [(95, true), (96, false)] {
        let mut near = Near::new(Tells::Sooner);
        let all = near.many(6, 0);
        let [first, one, other, back, left, right] = all[..] else {
            panic!("there are six")
        };
        for (from, to) in [one, other]
            .into_iter()
            .flat_map(|from| [back, left, right].map(|to| (from, to)))
        {
            near.link(from, to);
        }
        near.link(back, first);
        for _ in 0..more {
            let from = near.add(HERE);
            near.link(from, first);
        }
        let starts = [[first, one], [first, other]];
        let (rows, sought) = closed(&near, &starts, &circle(Along::Out));
        assert_eq!(rows, starts.map(|[a, b]| path(&[a, b, back])));
        let sought: BTreeSet<_> = sought.iter().map(|ends| ends.from()).collect();
        let wanted: &[_] = if is_read {
            &[back]
        } else {
            &[back, left, right]
        };
        assert_eq!(sought, wanted.iter().copied().collect(), "{more} more");
    }
}

#[test]
fn what_a_part_does_not_have_of_a_vertex_does_not_stop_its_rows() {
    for (tells, sought_in_vain) in [(Tells::Sooner, false), (Tells::Later, true)] {
        let mut near = Near::new(tells);
        let all = near.many(4, 0);
        let there = near.add(THERE);
        let [first, second, back, left] = all[..] else {
            panic!("there are four")
        };
        for (from, to) in [(second, back), (second, left), (back, first), (back, there)] {
            near.link(from, to);
        }
        let new = new_vertex(0).unwrap();
        for (starts, wanted, looks) in [
            (vec![[there, second]], vec![there], 2),
            // One that is elsewhere hides what is known of the others only
            // where that is not told before.
            (
                vec![[there, second], [first, second]],
                vec![there, first],
                if sought_in_vain { 4 } else { 3 },
            ),
            (vec![[new, second], [first, second]], vec![first], 1),
        ] {
            let (rows, sought) = closed(&near, &starts, &circle(Along::Out));
            let wanted = wanted.into_iter().map(|start| path(&[start, second, back]));
            assert_eq!(rows, wanted.collect::<Vec<_>>());
            assert_eq!(sought.len(), looks, "{tells:?} {starts:?}");
        }
    }
}

/// The edges that lead into `vertex`.
fn into(vertex: GlobalVertexId) -> Side {
    Side {
        vertex,
        along: Along::In,
        label: LABEL,
    }
}

#[test]
fn a_hop_leads_only_where_another_part_told_that_a_circle_closes() {
    let mut near = Near::new(Tells::Sooner);
    let all = near.many(5, 0);
    let [there, other] = [THERE; 2].map(|vgp| near.add(vgp));
    let [first, second, back, left, right] = all[..] else {
        panic!("there are five")
    };
    for (from, to) in [(second, back), (second, left), (second, right)] {
        near.link(from, to);
    }
    near.link(left, first);
    for (from, to) in [(back, there), (left, other), (right, other)] {
        near.link(from, to);
    }
    let mut afar = Afar::default();
    afar.add(into(there), 0, vec![back]);
    // What is at hand is looked at there.
    afar.add(into(first), 0, vec![right]);
    let run = Run::new(&near, Layouts::default()).hearing(Arc::new(afar));
    let steps = circle(Along::Out);
    let starts = [[there, second], [other, second], [first, second]];
    let rows = starts.iter().map(|start| Placed::new(0, path(start)));
    let mut way = Way::new(rows.collect(), Unmoved::Sent);
    let gone = way.go((run, BTreeSet::new), &steps, usize::MAX);
    assert!(matches!(gone.now_or_never(), Some(Ok(Stage::Over))));
    let paths = [
        [there, second, back],
        [other, second, left],
        [other, second, right],
        [first, second, left],
    ];
    let ends = ends(way, &steps).into_iter().map(|(_, row)| row);
    assert_eq!(ends.collect::<Vec<_>>(), paths.map(|taken| path(&taken)));
    let sought = std::mem::take(&mut *near.sought.lock().unwrap());
    let sought: BTreeSet<_> = sought.into_iter().collect();
    // Only of the one that nothing is known of, one is looked for in vain.
    let wanted = paths.into_iter().chain([[other, second, back]]);
    let wanted = wanted.map(|[to, _, from]| Ends::new(from, LABEL, to));
    assert_eq!(sought, wanted.collect());
}

/// A vertex with so many edges into it, all from one other.
fn entered(near: &mut Near, count: usize) -> GlobalVertexId {
    let [vertex, from] = [HERE; 2].map(|vgp| near.add(vgp));
    for _ in 0..count {
        near.link(from, vertex);
    }
    vertex
}

/// What `briefing` tells of `vertices` once these rows came too.
fn hear(briefing: &mut Briefing, near: &Near, came: &[(Standing, Placed)]) {
    let run = Run::new(near, Layouts::default());
    let Ok(()) = briefing.hear(&run, came).now_or_never().unwrap();
}

#[test]
fn a_part_tells_of_its_vertices_what_the_rows_that_leave_it_want_to_know() {
    let mut near = Near::new(Tells::Sooner);
    let [some, more, past, stays] =
        [1, MOST_FOR_A_ROW + 1, 1, 1].map(|count| entered(&mut near, count));
    let there = near.add(THERE);
    let steps = circle(Along::Out);
    let leaving = |vertex, step| {
        let row = path(&[vertex, there]);
        (Standing::Wanting(THERE), Placed::new(step, row))
    };
    let mut briefing = Briefing::of(&steps);
    let whole = (Standing::Whole, leaving(stays, 0).1);
    let mut came = vec![
        leaving(some, 0),
        leaving(more, 0),
        leaving(past, 1),
        leaving(there, 0),
        whole,
    ];
    hear(&mut briefing, &near, &came);
    let _before = near.told();
    // What was told is not read again, and one more row is worth more.
    came.push(leaving(more, 0));
    hear(&mut briefing, &near, &came);
    assert_eq!(near.told(), [1]);
    let told = briefing.into_told();
    let has = [some, more, past, there, stays].map(|vertex| told.has(&into(vertex)));
    assert_eq!(has, [true, true, false, false, false]);
    assert_eq!(told.ends(&into(some)).map(<[_]>::len), Some(1));
    // It is of use up to the step that wants it, and no longer.
    let row = path(&[some]);
    let is_told = |step| !told.worth_telling(once((step, &row)), |_| false).is_empty();
    assert_eq!([0, 1].map(is_told), [true, false]);
}

#[test]
fn a_part_reads_no_more_in_one_go_than_it_should_to_tell_of() {
    let mut near = Near::new(Tells::Sooner);
    let [half, rest, one] = [128, 128, 1].map(|count| entered(&mut near, count));
    let ends = |rows: &[(GlobalVertexId, usize)]| {
        let sides: BTreeMap<_, _> = rows.iter().map(|(of, rows)| (into(*of), *rows)).collect();
        let run = Run::new(&near, Layouts::default());
        let found = run.ends(&sides).now_or_never().unwrap().unwrap();
        found.into_iter().map(|(side, _)| side).collect::<Vec<_>>()
    };
    assert_eq!(ends(&[(half, 2), (rest, 2)]), [half, rest].map(into));
    assert_eq!(
        ends(&[(half, 2), (rest, 1), (one, 1)]),
        [half, one].map(into)
    );
    assert_eq!(
        ends(&[(half, 9), (rest, 9), (one, 9)]),
        [half, rest].map(into)
    );
}
