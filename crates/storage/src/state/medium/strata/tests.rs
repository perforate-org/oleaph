use std::num::NonZeroUsize;
use std::ops::Bound::Unbounded;
use std::path::Path;

use oleaph_codec::{Order, Reader};
use proptest::prelude::*;

use super::Strata;
use crate::command::Command;
use crate::command::txn::WriteBatch;
use crate::span::{End, Limit, Span, Window};
use crate::state::{
    AnyMedium, Budget, Entry, Keys as _, KvState, KvStateOn, Layering, Medium, Memory, Paged,
    Restrata, Spans, Stratified as _, Sure as _, Versions,
};
use crate::version::{Retention, Version};

/// Pages in a new store in `dir`.
fn pages(dir: &Path) -> Paged {
    Paged::open(dir).unwrap()
}

fn retention(kept: u64) -> Retention {
    Retention::new(std::num::NonZeroU64::new(kept).unwrap())
}

fn budget(keys: usize) -> Budget {
    Budget::new(NonZeroUsize::new(keys).unwrap())
}

/// The keys from `start` up to `end`, one byte each.
fn span(start: u8, end: u8) -> Option<Span> {
    Span::new([start], End::Before(vec![end]))
}

/// Everything a state reads: every key's versions and its encoding.
fn everything<M: Medium>(state: &KvStateOn<M>) -> (Vec<(Vec<u8>, Versions)>, Vec<u8>)
where
    M::Error: std::fmt::Debug,
{
    let versions = state
        .all_versions()
        .map(|record| {
            let (key, versions) = record.unwrap();
            (key.into_owned(), versions.into_owned())
        })
        .collect();
    let mut encoded = Vec::new();
    state.encode(&mut encoded).unwrap();
    (versions, encoded)
}

/// Checkpoints the pages of `state` with its head as meta.
fn checkpoint(state: &mut KvStateOn<AnyMedium>) {
    let mut head = Vec::new();
    state.encode_head(&mut head).unwrap();
    let mut checkpoints = state.checkpoints().unwrap().unwrap();
    let written = checkpoints
        .freeze(head, &oleaph_graph::Partitions::default())
        .unwrap()
        .unwrap()
        .write()
        .unwrap();
    checkpoints.install(written).unwrap();
}

/// What a test does next.
#[derive(Debug, Clone)]
enum Step {
    /// Applies a batch: each key put, or deleted.
    Write(Vec<(u8, Option<u8>)>),
    /// Keeps these spans in pages from now on.
    Page(Vec<(u8, u8)>),
    /// Moves keys this many steps, a step of this many keys.
    Move(u8, usize),
    /// Checkpoints the pages, and opens the state from them again.
    Reopen,
}

fn steps() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => proptest::collection::vec((0..16_u8, proptest::option::of(any::<u8>())), 1..6)
            .prop_map(Step::Write),
        1 => proptest::collection::vec((0..17_u8, 0..17_u8), 0..3).prop_map(Step::Page),
        2 => (1..6_u8, 1..4_usize).prop_map(|(steps, keys)| Step::Move(steps, keys)),
        1 => Just(Step::Reopen),
    ]
}

/// A bound of a range read: none, or a key with or without it.
type Edge = Option<(bool, Vec<u8>)>;

fn bounds() -> impl Strategy<Value = Edge> {
    proptest::option::of((any::<bool>(), proptest::collection::vec(0..17_u8, 1..3)))
}

/// `edge` as a range's bound: a key included or excluded, or none.
fn bound(edge: &Edge) -> std::ops::Bound<&[u8]> {
    match edge {
        None => Unbounded,
        Some((true, key)) => std::ops::Bound::Included(key),
        Some((false, key)) => std::ops::Bound::Excluded(key),
    }
}

fn batch(writes: &[(u8, Option<u8>)]) -> WriteBatch {
    writes
        .iter()
        .fold(WriteBatch::new(), |batch, (key, value)| match value {
            Some(value) => batch.put([*key], [*value]),
            None => batch.delete([*key]),
        })
}

/// A state whose keys start in memory alone, moved between memory and
/// pages as it goes, by a step at a time.
struct Moving {
    dir: tempfile::TempDir,
    state: KvStateOn<AnyMedium>,
    paged: Spans,
}

impl Moving {
    fn new(kept: u64) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            state: KvStateOn::on(AnyMedium::default(), retention(kept)),
            paged: Spans::default(),
        }
    }

    /// One step: given pages, when it has none and some keys go there.
    fn step(&mut self, keys: usize) -> Restrata {
        let step = self
            .state
            .restrata(Layering::new(&self.paged, budget(keys)))
            .unwrap();
        if step != Restrata::Unpaged {
            return step;
        }
        let given = Layering::new(&self.paged, budget(keys))
            .with_pages(pages(&self.dir.path().join("pages")));
        self.state.restrata(given).unwrap()
    }

    /// Checkpoints the pages, if there are any, and opens the state again
    /// from them: every key in pages.
    fn reopen(&mut self) {
        if !self.dir.path().join("pages").is_dir() {
            return;
        }
        checkpoint(&mut self.state);
        let retention = self.state.retention();
        drop(std::mem::replace(
            &mut self.state,
            KvStateOn::on(AnyMedium::default(), retention),
        ));
        let keys = AnyMedium::from(pages(&self.dir.path().join("pages")));
        let head = keys.checkpointed().unwrap().to_vec();
        self.state = KvStateOn::reopen(&mut Reader::new(&head), keys).unwrap();
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, ..ProptestConfig::default() })]

    /// A state whose spans move between memory and pages, a step at a
    /// time between commands, and that opens again from its checkpoints,
    /// reads, decides and encodes as one in memory that applies the same
    /// commands; and it settles where it is told.
    #[test]
    fn a_state_moved_between_media_matches_one_in_memory(
        kept in 1..4_u64,
        script in proptest::collection::vec(steps(), 1..40),
        split in 0..17_u8,
        ranges in proptest::collection::vec((bounds(), bounds()), 1..4),
    ) {
        let mut memory = KvState::new(retention(kept));
        let mut moving = Moving::new(kept);
        let mut version = 0_u64;
        for step in script {
            match step {
                Step::Write(writes) => {
                    version = version.checked_add(1).unwrap();
                    let command = Command::Kv(batch(&writes));
                    let expected = memory.apply(Version::new(version), command.clone()).sure();
                    let outcome = moving.state.apply(Version::new(version), command).unwrap();
                    prop_assert_eq!(outcome, expected, "decision at {}", version);
                }
                Step::Page(spans) => {
                    moving.paged = Spans::default();
                    spans.into_iter().filter_map(|(start, end)| span(start, end)).for_each(|span| moving.paged.insert(&span));
                }
                Step::Move(count, keys) => {
                    for _ in 0..count {
                        let _step = moving.step(keys);
                    }
                }
                Step::Reopen => moving.reopen(),
            }
            prop_assert_eq!(everything(&moving.state), everything(&memory), "state at {}", version);
            prop_assert_eq!(moving.state.footprint().unwrap(), memory.footprint().sure(), "footprint at {}", version);
            prop_assert_eq!(moving.state.middle().unwrap(), memory.middle().sure(), "middle at {}", version);
            for readable in memory.horizon().get()..=memory.version().get() {
                let at = Version::new(readable);
                let expected: Vec<Entry<'_>> = memory.view(at).unwrap().range(Unbounded, Unbounded).map(crate::state::Sure::sure).collect();
                let read: Vec<Entry<'_>> = moving.state.view(at).unwrap().range(Unbounded, Unbounded).map(Result::unwrap).collect();
                prop_assert_eq!(read, expected, "view at {}", at);
            }
            let newest = memory.version();
            for (start, end) in &ranges {
                let (start, end) = (bound(start), bound(end));
                let expected: Vec<Entry<'_>> = memory.view(newest).unwrap().range(start, end).map(crate::state::Sure::sure).collect();
                let read: Vec<Entry<'_>> = moving.state.view(newest).unwrap().range(start, end).map(Result::unwrap).collect();
                prop_assert_eq!(&read, &expected, "range {:?}..{:?} at {}", start, end, newest);
                for order in [Order::Ascending, Order::Descending] {
                    let mut keys = expected.iter().map(|(key, _)| key);
                    let first = moving.state.keys.first_holding(order, (start, end), newest).unwrap();
                    prop_assert_eq!(first.as_deref(), order.take(&mut keys).map(AsRef::as_ref), "first {:?}", order);
                }
                let Some(span) = Span::between(start, end) else {
                    continue;
                };
                for (order, most) in [(Order::Ascending, 3), (Order::Descending, 3), (Order::Descending, usize::MAX)] {
                    let mut all = expected.clone();
                    if order == Order::Descending {
                        all.reverse();
                    }
                    all.truncate(most);
                    let window = Window::new(span.clone(), order, Limit::entries(u64::try_from(most).unwrap()));
                    let few: Vec<Entry<'_>> = moving.state.latest().window(&window).map(Result::unwrap).collect();
                    prop_assert_eq!(&few, &all, "{:?}", window);
                    let held: Vec<Entry<'_>> = memory.latest().window(&window).map(crate::state::Sure::sure).collect();
                    prop_assert_eq!(held, all, "{:?} in memory", window);
                }
            }
        }
        // It settles, at most a step per key and span besides.
        let settled = (0..200).find(|_| moving.step(1) == Restrata::Settled);
        prop_assert!(settled.is_some(), "settles");
        prop_assert_eq!(everything(&moving.state), everything(&memory), "settled");
        prop_assert_eq!(moving.state.middle().unwrap(), memory.middle().sure(), "settled middle");
        moving.reopen();
        prop_assert_eq!(everything(&moving.state), everything(&memory), "opened again");

        // Takes a snapshot in place of what it holds, on either medium.
        let refilled_dir = tempfile::tempdir().unwrap();
        for keys in [AnyMedium::default(), AnyMedium::from(pages(refilled_dir.path()))] {
            let mut refilled = KvStateOn::on(keys, retention(kept));
            refilled.refill(memory.clone()).unwrap();
            prop_assert_eq!(everything(&refilled), everything(&memory), "refilled");
            prop_assert_eq!(refilled.footprint().unwrap(), memory.footprint().sure(), "refilled footprint");
            prop_assert_eq!(refilled.middle().unwrap(), memory.middle().sure(), "refilled middle");
        }

        // Splits, into a strata of its own.
        let right_dir = tempfile::tempdir().unwrap();
        let into = if moving.dir.path().join("pages").is_dir() {
            AnyMedium::from(pages(right_dir.path()))
        } else {
            AnyMedium::default()
        };
        let right = moving.state.split_off(&[split], into).unwrap();
        let right_memory = memory.split_off(&[split], Memory::default()).sure();
        prop_assert_eq!(everything(&moving.state), everything(&memory), "left half");
        prop_assert_eq!(everything(&right), everything(&right_memory), "right half");
        prop_assert_eq!(moving.state.footprint().unwrap(), memory.footprint().sure(), "left footprint");
        prop_assert_eq!(right.footprint().unwrap(), right_memory.footprint().sure(), "right footprint");
    }
}

/// Keys go into pages and come back to memory a step at a time, a
/// step's budget of keys each, and the spans resident follow.
#[test]
fn spans_move_a_budget_of_keys_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::default();
    let newest = Version::new(1);
    for key in 0..10_u8 {
        let mut versions = Versions::default();
        versions.write(newest, Some([key].into()));
        memory.keep(&[key], versions);
    }
    let mut strata = Strata::over(pages(dir.path()), memory);
    let paged = Spans::from(&span(2, 8).unwrap());
    let step = |moved: &mut Strata, to: &Spans| {
        moved
            .restrata(Layering::new(to, budget(4)), newest)
            .unwrap()
    };
    // Every key goes into pages first, four at a time.
    for _ in 0..3 {
        assert_eq!(step(&mut strata, &paged), Restrata::Going, "seeding");
    }
    assert_eq!(strata.pages.count(), 10, "seeded");
    assert_eq!(strata.count(), 10, "counted once");
    assert_eq!(step(&mut strata, &paged), Restrata::Going, "four leave");
    let mut left = Spans::from(Span::FULL);
    let gone = Span::new([2], End::Before(vec![5, 0])).unwrap();
    left = left.without(&Spans::from(gone));
    assert_eq!(strata.resident(), &left, "up to the fourth");
    assert_eq!(step(&mut strata, &paged), Restrata::Going, "two leave");
    let mut resident = Spans::from(Span::FULL);
    resident = resident.without(&Spans::from(span(2, 8).unwrap()));
    assert_eq!(strata.resident(), &resident, "the span");
    assert_eq!(strata.memory.count(), 4, "in memory");
    assert_eq!(strata.count(), 10, "counted once");
    assert_eq!(step(&mut strata, &paged), Restrata::Settled, "settled");

    let none = Spans::default();
    assert_eq!(step(&mut strata, &none), Restrata::Going, "four come back");
    assert_eq!(step(&mut strata, &none), Restrata::Going, "the rest");
    assert_eq!(strata.resident(), &Spans::from(Span::FULL), "all");
    assert_eq!(strata.memory.count(), 10, "all in memory");
    assert_eq!(strata.count(), 10, "counted once");
    assert_eq!(step(&mut strata, &none), Restrata::Settled, "settled");
}

/// A medium in memory alone moves nothing until some keys go into pages;
/// given pages, it keeps its keys over them.
#[test]
fn memory_takes_pages_to_page_keys() {
    let dir = tempfile::tempdir().unwrap();
    let paged = Spans::from(&span(2, 8).unwrap());
    let mut any = AnyMedium::default();
    assert_eq!(
        any.restrata(Layering::new(&Spans::default(), budget(1)), Version::ZERO)
            .unwrap(),
        Restrata::Settled,
        "nothing to page"
    );
    assert_eq!(
        any.restrata(Layering::new(&paged, budget(1)), Version::ZERO)
            .unwrap(),
        Restrata::Unpaged,
        "no pages"
    );
    assert!(matches!(any, AnyMedium::Memory(_)), "still in memory");
    let layering = Layering::new(&paged, budget(1)).with_pages(pages(dir.path()));
    assert_eq!(
        any.restrata(layering, Version::ZERO).unwrap(),
        Restrata::Going,
        "takes them"
    );
    assert!(matches!(any, AnyMedium::Strata(_)), "over pages");
}
