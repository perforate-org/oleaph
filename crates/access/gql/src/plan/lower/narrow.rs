//! Rows made few on their way: what no later step reads is dropped, and
//! those alike from then on go on as one.
//!
//! Paths that meet in a vertex go the same ways from there. When all that
//! is asked of them is how many they are, or which vertices they come to,
//! one row does for all of them, and a query takes as long as the graph is
//! large, not as there are paths in it.
//!
//! Where nothing reads which vertices a scan or a hop comes to, but only how
//! many, no row is made for each: the graph knows how many there are.

use std::collections::BTreeSet;

use lara_graph::NodeLabel;
use leaph_gql::ast::AggregateFunc;

use crate::catalog::Catalog;
use crate::catalog::index::End;
use crate::plan::early::mentions;
use crate::plan::expr::reads;
use crate::plan::expr::{Expr, Fold};
use crate::plan::lower::tables::Said;
use crate::plan::{Along, Hop, Landing, Listed, Reach, Repeats, Slot, Step, Taken};

/// `steps`, with a [`Step::Alike`] before each that makes many rows of one
/// where rows may be alike by then, if what looks at all of them in the end
/// takes one for several.
///
/// What the tables of `catalog` say of the ends of edges has a row for each
/// vertex that some come to, where they were gone through one by one.
pub(super) fn narrow(steps: Vec<Step>, catalog: &Catalog) -> Vec<Step> {
    let mut mentioned = BTreeSet::new();
    let mut out = Vec::with_capacity(steps.len());
    let mut run = Vec::new();
    // What the rows hold where the run begins, and where it has come to.
    let mut began = Held::default();
    let mut held = Held::default();
    for mut step in steps {
        mentions(&mut step, &mut mentioned);
        held.add(&mut step);
        if step.is_by_row() {
            run.push(step);
            continue;
        }
        let run = std::mem::take(&mut run);
        let began = std::mem::replace(&mut began, held.clone());
        if let Step::Fold { times, .. } = &mut step {
            // One that no other rows have, from the first step on.
            let fresh = mentioned.last().map_or(Slot::FIRST, |last| last.next());
            let _is_new = mentioned.insert(fresh);
            *times = fresh;
            out.extend(narrowed(turned(run, catalog), Some(fresh), began));
        } else if matches!(step, Step::Project(_, Repeats::Dropped)) {
            out.extend(narrowed(run, None, began));
        } else {
            out.extend(run);
        }
        out.push(step);
    }
    out.extend(run);
    out
}

/// `steps`, where a count of what a scan or a hop put in a place is one of the
/// rows: it is there in each of them.
pub(super) fn counting_rows(mut steps: Vec<Step>) -> Vec<Step> {
    let mut there = BTreeSet::new();
    for step in &mut steps {
        if let Step::Fold { folds, .. } = step {
            for (_, fold) in folds {
                count_rows(fold, &there);
            }
            there.clear();
        } else if let Step::Project(columns, _) = step {
            let is_there =
                |value: &Expr| matches!(value, Expr::Bound(slot) if there.contains(slot));
            let columns = columns.iter().filter(|(_, value)| is_there(value));
            there = columns.map(|(slot, _)| *slot).collect();
        } else if let Step::Combine { .. } = step {
            there.clear();
        } else if let Step::Scan(slot, _) = step {
            there.extend([*slot]);
        } else if let Step::Hop(hop) = step
            && hop.reach == Reach::One
        {
            there.extend(hop.to.filled());
            there.extend(hop.edge.and_then(Landing::filled));
        }
    }
    steps
}

/// Has `fold` count rows if it counts what is in one of the places `there`,
/// none of which is ever NULL.
fn count_rows(fold: &mut Fold, there: &BTreeSet<Slot>) {
    let is_there = matches!(&fold.value, Some(Expr::Bound(slot)) if there.contains(slot));
    if is_there && fold.function == AggregateFunc::Count && fold.repeats == Repeats::Kept {
        fold.function = AggregateFunc::CountStar;
        fold.value = None;
    }
}

/// `step`, after which the places `live` are read, as one that has a row stand
/// for all that come of it, with how many they are in `times`, if none of them
/// is read.
fn summed(step: Step, live: &BTreeSet<Slot>, times: Slot) -> Step {
    if let Step::Scan(slot, listed) = step
        && !live.contains(&slot)
    {
        return Step::Census(listed, times);
    }
    if let Step::Hop(hop) = &step
        && is_unread(hop, live)
    {
        return Step::Tally(hop.clone(), times);
    }
    step
}

/// Whether the edges that `hop` takes are only to be counted, each of them one
/// that the graph counts, where the places `live` are read after it.
fn is_unread(hop: &Hop, live: &BTreeSet<Slot>) -> bool {
    let is_unread =
        |landing: Landing| matches!(landing, Landing::Fill(slot) if !live.contains(&slot));
    // Both ways, a loop would count twice.
    matches!(hop.along, Along::Out | Along::In)
        && matches!(hop.taken, Taken::Of(_))
        && hop.reach == Reach::One
        && is_unread(hop.to)
        && hop.edge.is_none_or(is_unread)
}

/// `run`, whose rows are taken one for several with how many they are, where a
/// hop from every vertex of a table comes to others of it, and no later step
/// reads which it left: it is then taken from these others backwards, each
/// of which is there once, with how many there are to it.
fn turned(mut run: Vec<Step>, catalog: &Catalog) -> Vec<Step> {
    let live = live(&mut run);
    for at in 0..run.len() {
        let next = at.saturating_add(1);
        let Some([first, second]) = run.get_mut(at..next.saturating_add(1)) else {
            break;
        };
        let after = live.get(next.saturating_add(1)).and_then(Option::as_ref);
        if let (Step::Scan(from, Listed::With(label)), Step::Hop(hop), Some(after)) =
            (&mut *first, &mut *second, after)
            && let Some(back) = backwards(hop, (*from, *label), catalog)
            && after.contains(&back.from)
            && is_unread(&back, after)
        {
            *from = back.from;
            *hop = back;
        }
    }
    run
}

/// `hop`, from every vertex of `label` in the place `from`, as it is from where
/// it leads, if that is every vertex of the label that it leads to.
fn backwards(hop: &Hop, (from, label): (Slot, NodeLabel), catalog: &Catalog) -> Option<Hop> {
    let (Taken::Of(edges), Landing::Fill(to)) = (&hop.taken, hop.to) else {
        return None;
    };
    let along = match hop.along {
        Along::Out => Along::In,
        Along::In => Along::Out,
        Along::Either | Along::Neither => return None,
    };
    let is_within = [End::From, End::To]
        .into_iter()
        .all(|end| Said(catalog).label_at(*edges, end) == Some(label));
    (is_within && hop.from == from).then(|| Hop {
        from: to,
        to: Landing::Fill(from),
        along,
        ..hop.clone()
    })
}

/// `run`, whose rows are taken one for several with how many they are in
/// `times`, where the rows before it hold what is in `held`.
fn narrowed(mut run: Vec<Step>, times: Option<Slot>, mut held: Held) -> Vec<Step> {
    let ahead = live(&mut run);
    let afterwards: Vec<_> = ahead.iter().skip(1).cloned().chain([None]).collect();
    let mut out = Vec::with_capacity(run.len());
    for ((mut step, live), after) in run.into_iter().zip(ahead).zip(afterwards) {
        if is_widening(&step)
            && let Some(live) = live
            && held.has_more_than(&live)
        {
            let of = held.only(&live);
            out.push(Step::Alike { of, times });
        }
        if let Step::Project(columns, _) = &mut step {
            let times = times.map(|slot| (slot, Expr::Bound(slot)));
            columns.extend(times);
        }
        held.add(&mut step);
        if let (Some(times), Some(after)) = (times, after) {
            step = summed(step, &after, times);
        }
        out.push(step);
    }
    out
}

/// The places that `steps` read of the rows before them; `None` when all may
/// be.
pub(crate) fn live_after(steps: &[Step]) -> Option<BTreeSet<Slot>> {
    let ends = steps
        .iter()
        .position(|step| matches!(step, Step::Project(..)))?;
    let mut steps: Vec<_> = steps.iter().take(ends.saturating_add(1)).cloned().collect();
    live(&mut steps).into_iter().next().flatten()
}

/// The places that are read from each step of `run` on; `None` when all
/// may be.
fn live(run: &mut [Step]) -> Vec<Option<BTreeSet<Slot>>> {
    let mut live: Option<BTreeSet<Slot>> = None;
    let mut all = Vec::with_capacity(run.len());
    for step in run.iter_mut().rev() {
        if let Step::Project(columns, _) = step {
            let read = live.insert(BTreeSet::new());
            for (_, value) in columns {
                reads(value, read);
            }
        } else if let Some(live) = &mut live {
            mentions(step, live);
        }
        all.push(live.clone());
    }
    all.reverse();
    all
}

/// Whether `step` may make many rows of one, at the cost of a read.
const fn is_widening(step: &Step) -> bool {
    matches!(
        step,
        Step::Scan(..)
            | Step::Lookup(..)
            | Step::Worded(_)
            | Step::Nearest(_)
            | Step::Closest(_)
            | Step::Hop(_)
            | Step::Search(_)
            | Step::Along(..)
            | Step::Near(..)
            | Step::Unnest { .. }
            | Step::Optional(_)
            | Step::Pair { .. }
            | Step::Each { .. }
            | Step::Fixpoint(_)
    )
}

/// The places that rows on their way hold something in.
#[derive(Default, Clone)]
struct Held {
    /// What rows that are alike in all else may differ in.
    apart: BTreeSet<Slot>,
    /// The edges of single hops: few rows differ in one alone.
    edges: BTreeSet<Slot>,
}

impl Held {
    /// Whether rows may differ in what is not `live`.
    fn has_more_than(&self, live: &BTreeSet<Slot>) -> bool {
        !self.apart.is_subset(live)
    }

    /// Those that are `live`: the only ones held from here on.
    fn only(&mut self, live: &BTreeSet<Slot>) -> Vec<Slot> {
        self.apart.retain(|slot| live.contains(slot));
        self.edges.retain(|slot| live.contains(slot));
        self.apart.union(&self.edges).copied().collect()
    }

    /// Adds what `step` fills.
    fn add(&mut self, step: &mut Step) {
        if matches!(step, Step::Project(..)) {
            *self = Self::default();
            self.apart.extend(step.places());
        } else if let Step::Hop(hop) | Step::Near(hop, _) = step
            && hop.reach == Reach::One
        {
            self.edges.extend(hop.edge.and_then(Landing::filled));
            self.apart.extend(hop.to.filled());
        } else if let Step::Beside(_) = step {
            // Not what is found on the way there.
            self.apart.extend(step.places());
        } else if let Step::Along(hop, _) = step {
            self.edges.extend(hop.edge.and_then(Landing::filled));
            self.apart
                .extend(hop.to.filled().into_iter().chain([hop.from]));
        } else {
            mentions(step, &mut self.apart);
        }
    }
}
#[cfg(test)]
mod tests {
    use lara_graph::EdgeLabel;
    use leaph_gql::ast::AggregateFunc;

    use super::{counting_rows, live_after, turned};
    use crate::catalog::Catalog;
    use crate::catalog::name::Name;
    use crate::catalog::table::alteration::tests::done;
    use crate::plan::expr::{Expr, Fold};
    use crate::plan::{
        Along, Branch, Chosen, Hop, Landing, Listed, Measure, Once, Reach, Repeats, Slot, Step,
        Taken, Told, Walks,
    };

    /// As [`super::narrow`], of a graph without tables.
    fn narrow(steps: Vec<Step>) -> Vec<Step> {
        super::narrow(steps, &Catalog::default())
    }

    /// The place `at`.
    fn slot(at: usize) -> Slot {
        std::iter::successors(Some(Slot::FIRST), |slot| Some(slot.next()))
            .nth(at)
            .unwrap()
    }

    fn scan(at: usize) -> Step {
        Step::Scan(slot(at), Listed::Every)
    }

    fn hop(from: usize, to: usize, edge: Option<usize>, reach: Reach) -> Step {
        Step::Hop(Hop {
            from: slot(from),
            to: Landing::Fill(slot(to)),
            edge: edge.map(|edge| Landing::Fill(slot(edge))),
            along: Along::Out,
            taken: Taken::None,
            reach,
            closing: Vec::new(),
            toward: None,
        })
    }

    fn one(from: usize, to: usize) -> Step {
        hop(from, to, None, Reach::One)
    }

    fn many() -> Reach {
        Reach::Many(Box::new(Walks {
            least: 1,
            most: Some(2),
            once: Once::Nothing,
            chosen: Chosen::All,
            measure: Measure::Length,
            asked: Vec::new(),
            told: Told::Each,
            near: None,
            far: None,
            walk: None,
        }))
    }

    fn project(of: &[usize], repeats: Repeats) -> Step {
        let columns = of.iter().map(|at| (slot(*at), Expr::Bound(slot(*at))));
        Step::Project(columns.collect(), repeats)
    }

    /// Those of `of`, and one row of those alike.
    fn distinct(of: &[usize]) -> [Step; 2] {
        [Repeats::Kept, Repeats::Dropped].map(|repeats| project(of, repeats))
    }

    fn fold() -> Step {
        Step::Fold {
            by: Vec::new(),
            sets: None,
            folds: Vec::new(),
            times: slot(0),
        }
    }

    /// Each step that makes rows alike one: its place, and what it keeps.
    fn alike(steps: &[Step]) -> Vec<(usize, Vec<usize>)> {
        let steps = steps.iter().enumerate();
        let alike = steps.filter_map(|(at, step)| {
            let Step::Alike { of, .. } = step else {
                return None;
            };
            Some((at, of.iter().map(|slot| slot.get()).collect()))
        });
        alike.collect()
    }

    /// As [`alike`], of `steps` and then the vertices `of` told apart.
    fn before_distinct(
        steps: impl IntoIterator<Item = Step>,
        of: &[usize],
    ) -> Vec<(usize, Vec<usize>)> {
        alike(&narrow(steps.into_iter().chain(distinct(of)).collect()))
    }

    #[test]
    fn what_no_later_step_reads_is_dropped_before_the_next_hop() {
        let path = || [scan(0), one(0, 1), one(1, 2), one(2, 3)];
        assert_eq!(before_distinct(path(), &[3]), [(2, vec![1]), (4, vec![2])]);
        assert_eq!(before_distinct(path(), &[0, 3]), [(3, vec![0, 2])]);
        assert_eq!(before_distinct(path(), &[0, 1, 2, 3]), []);
    }

    #[test]
    fn rows_stay_apart_for_whoever_wants_them_all() {
        let steps = vec![scan(0), one(0, 1), one(1, 2), project(&[2], Repeats::Kept)];
        assert_eq!(alike(&narrow(steps.clone())), []);
        let slice = Step::Slice {
            skip: None,
            most: None,
        };
        let sliced = steps.into_iter().chain([slice]).collect();
        assert_eq!(alike(&narrow(sliced)), []);
    }

    #[test]
    fn an_edge_alone_tells_few_rows_apart() {
        let after = |reach: Reach, of: &[usize]| {
            before_distinct([scan(0), hop(0, 1, Some(4), reach), one(1, 2)], of)
        };
        assert_eq!(after(Reach::One, &[0, 2]), []);
        assert_eq!(after(many(), &[0, 2]), [(2, vec![0, 1])]);
        // It is kept beside the others, or dropped with them.
        assert_eq!(after(Reach::One, &[4, 2]), [(2, vec![1, 4])]);
        assert_eq!(after(Reach::One, &[2]), [(2, vec![1])]);
    }

    #[test]
    fn each_step_that_makes_many_rows_makes_them_of_few() {
        let branch = || Branch {
            mark: slot(7),
            steps: vec![one(1, 2)],
        };
        let each = Step::Each {
            steps: vec![one(1, 2)],
            fills: vec![slot(2)],
            unmatched: crate::plan::Unmatched::Dropped,
        };
        let unnest = Step::Unnest {
            entry: slot(2),
            list: Expr::Bound(slot(1)),
            number: None,
            unnested: crate::plan::Unnested::Kept,
        };
        let pair = Step::Pair {
            left: branch(),
            right: branch(),
            fills: vec![slot(2)],
        };
        for step in [
            scan(2),
            one(1, 2),
            unnest,
            Step::Optional(branch()),
            pair,
            each,
        ] {
            let shown = format!("{step:?}");
            let found = before_distinct([scan(0), one(0, 1), step], &[1, 2]);
            assert_eq!(found, [(2, vec![1])], "{shown}");
        }
        let filter = Step::Filter(vec![Expr::Bound(slot(1))]);
        assert_eq!(before_distinct([scan(0), one(0, 1), filter], &[1]), []);
    }

    #[test]
    fn what_rows_hold_from_before_is_kept() {
        // A limit looks at all rows, so that the steps after it are others.
        let first = Step::Slice {
            skip: None,
            most: None,
        };
        let path = |of: &[usize]| {
            let hops = [one(0, 1), one(1, 2), one(2, 3)];
            before_distinct([scan(0), first.clone()].into_iter().chain(hops), of)
        };
        assert_eq!(path(&[0, 3]), [(4, vec![0, 2])]);
        assert_eq!(path(&[3]), [(3, vec![1]), (5, vec![2])]);
    }

    #[test]
    fn a_projection_begins_anew() {
        // The place 0 is another variable after it.
        let renamed = Step::Project(vec![(slot(0), Expr::Bound(slot(1)))], Repeats::Kept);
        let steps = [scan(0), one(0, 1), renamed, one(0, 1), one(1, 2)];
        assert_eq!(before_distinct(steps, &[2]), [(4, vec![1])]);
        let same = [scan(0), one(0, 1), project(&[1], Repeats::Kept), one(1, 2)];
        assert_eq!(before_distinct(same, &[1, 2]), []);
    }

    /// Asserts that a query that counts the rows of a scan and `then` makes
    /// `wanted` of the last of these steps.
    fn assert_counted(then: Option<Step>, wanted: &Step) {
        let rows = [project(&[], Repeats::Kept), fold()];
        let steps = std::iter::once(scan(0)).chain(then).chain(rows);
        let narrowed = narrow(steps.collect());
        let [.., last, Step::Project(..), Step::Fold { .. }] = &narrowed[..] else {
            panic!("{narrowed:?}");
        };
        assert_eq!(format!("{last:?}"), format!("{wanted:?}"));
    }

    /// A hop from 0 to 1 by the edge 2, along edges of a label.
    fn labeled() -> Hop {
        Hop {
            from: slot(0),
            to: Landing::Fill(slot(1)),
            edge: Some(Landing::Fill(slot(2))),
            along: Along::Out,
            taken: Taken::Of(EdgeLabel::new(3)),
            reach: Reach::One,
            closing: Vec::new(),
            toward: None,
        }
    }

    #[test]
    fn what_later_steps_read_is_known_once_a_projection_ends_them() {
        let steps = [one(1, 2), project(&[2], Repeats::Kept), one(3, 4)];
        let live = live_after(&steps).unwrap();
        assert!(live.contains(&slot(1)), "the hop sets out from it");
        assert!(!live.contains(&slot(0)) && !live.contains(&slot(3)));
        assert_eq!(live_after(&steps[..1]), None, "all may be read");
    }

    #[test]
    fn what_a_table_leads_to_is_counted_from_there() {
        let people = "CREATE TABLE person (id INTEGER PRIMARY KEY)";
        let knows = "CREATE EDGE TABLE knows (FROM person TO person)";
        let (catalog, _) = done(&Catalog::default(), people);
        let (catalog, _) = done(&catalog, knows);
        let person = catalog.node_label(&Name::new("person").unwrap()).unwrap();
        let hop = |from, to, along| {
            Step::Hop(Hop {
                from: slot(from),
                to: Landing::Fill(slot(to)),
                edge: None,
                along,
                taken: Taken::Of(catalog.edge_label(&Name::new("knows").unwrap()).unwrap()),
                ..labeled()
            })
        };
        let from = |at, on| {
            let scan = Step::Scan(slot(at), Listed::With(person));
            vec![scan, on, project(&[1], Repeats::Kept)]
        };
        let ahead = from(0, hop(0, 1, Along::Out));
        let back = from(1, hop(1, 0, Along::In));
        let shown = |steps: &[Step]| format!("{steps:?}");
        assert_eq!(shown(&turned(ahead.clone(), &catalog)), shown(&back));
        let untold = turned(ahead.clone(), &Catalog::default());
        assert_eq!(shown(&untold), shown(&ahead), "it may lead to others");
    }

    #[test]
    fn what_is_only_counted_is_not_listed() {
        assert_counted(None, &Step::Census(Listed::Every, slot(1)));
        for along in [Along::Out, Along::In] {
            let hop = Hop { along, ..labeled() };
            let tally = Step::Tally(hop.clone(), slot(3));
            assert_counted(Some(Step::Hop(hop)), &tally);
        }
        let nameless = Hop {
            edge: None,
            ..labeled()
        };
        let tally = Step::Tally(nameless.clone(), slot(2));
        assert_counted(Some(Step::Hop(nameless)), &tally);
        // Nobody asks how many rows these are, but for the rows.
        let listed = narrow(vec![scan(0), project(&[], Repeats::Kept)]);
        assert!(matches!(listed[..], [Step::Scan(..), _]), "{listed:?}");
    }

    #[test]
    fn what_is_read_or_not_counted_as_the_graph_does_is_listed() {
        let read = |at| [project(&[at], Repeats::Kept), fold()];
        let scanned = narrow(std::iter::once(scan(0)).chain(read(0)).collect());
        assert!(matches!(scanned[..], [Step::Scan(..), ..]), "{scanned:?}");
        for at in [1, 2] {
            let steps = [scan(0), Step::Hop(labeled())].into_iter();
            let narrowed = narrow(steps.chain(read(at)).collect());
            assert!(
                matches!(narrowed[..], [_, Step::Hop(_), ..]),
                "{narrowed:?}"
            );
        }
        let met = Landing::Meet(slot(0));
        let hops = [
            Hop {
                to: met,
                ..labeled()
            },
            Hop {
                edge: Some(met),
                ..labeled()
            },
            Hop {
                along: Along::Either,
                ..labeled()
            },
            Hop {
                taken: Taken::None,
                ..labeled()
            },
            Hop {
                reach: many(),
                ..labeled()
            },
        ];
        for hop in hops.map(Step::Hop) {
            assert_counted(Some(hop.clone()), &hop);
        }
    }

    /// What `function` of the value in `of` is taken for after `steps`: whether
    /// it counts the rows.
    fn counts_rows(
        steps: impl IntoIterator<Item = Step>,
        (function, repeats): (AggregateFunc, Repeats),
        of: usize,
    ) -> bool {
        let told = Fold {
            function,
            repeats,
            value: Some(Expr::Bound(slot(of))),
            fraction: None,
            filter: None,
            order: Vec::new(),
        };
        let last = Step::Fold {
            by: Vec::new(),
            sets: None,
            folds: vec![(slot(9), told)],
            times: slot(8),
        };
        let steps = counting_rows(steps.into_iter().chain([last]).collect());
        let Some(Step::Fold { folds, .. }) = steps.last() else {
            panic!("{steps:?}");
        };
        let [(_, made)] = &folds[..] else {
            panic!("{folds:?}");
        };
        made.function == AggregateFunc::CountStar && made.value.is_none()
    }

    #[test]
    fn a_count_of_what_is_always_there_is_one_of_rows() {
        let count = (AggregateFunc::Count, Repeats::Kept);
        let path = || vec![scan(0), Step::Hop(labeled())];
        for of in [0, 1, 2] {
            assert!(counts_rows(path(), count, of), "{of}");
        }
        assert!(!counts_rows(path(), count, 3), "nothing put it there");
        assert!(!counts_rows(
            path(),
            (AggregateFunc::Count, Repeats::Dropped),
            1
        ));
        assert!(!counts_rows(path(), (AggregateFunc::Max, Repeats::Kept), 1));
        let after = |step: Step| path().into_iter().chain([step]).collect::<Vec<_>>();
        let renamed = Step::Project(vec![(slot(4), Expr::Bound(slot(1)))], Repeats::Kept);
        assert!(counts_rows(after(renamed.clone()), count, 4));
        assert!(!counts_rows(after(renamed), count, 1), "it is gone");
        assert!(!counts_rows(after(fold()), count, 1), "it is gone");
        let optional = Step::Optional(Branch {
            mark: slot(7),
            steps: vec![one(1, 5)],
        });
        assert!(!counts_rows(after(optional), count, 5), "it may be NULL");
        assert!(!counts_rows([scan(0), hop(0, 1, None, many())], count, 1));
    }

    #[test]
    fn a_row_keeps_how_many_it_stands_for_until_they_are_folded() {
        let renamed = Step::Project(vec![(slot(0), Expr::Bound(slot(2)))], Repeats::Kept);
        let path = [scan(0), one(0, 1), one(1, 2), renamed];
        let twice = path
            .clone()
            .into_iter()
            .chain([fold()])
            .chain(path)
            .chain([fold()]);
        let steps = narrow(twice.collect());
        assert_eq!(alike(&steps), [(2, vec![1]), (8, vec![1])]);
        // No other place is that of the number.
        for (half, own) in steps.chunks(6).zip([3, 4]) {
            let [
                ..,
                Step::Alike { times, .. },
                Step::Hop(_),
                Step::Project(columns, _),
                Step::Fold { times: folded, .. },
            ] = half
            else {
                panic!("{half:?}");
            };
            assert_eq!((*times, *folded), (Some(slot(own)), slot(own)));
            assert_eq!(columns.last(), Some(&(slot(own), Expr::Bound(slot(own)))));
        }
    }
}
