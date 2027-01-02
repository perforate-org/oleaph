use std::num::NonZeroUsize;
use std::ops::Bound::{self, Unbounded};
use std::path::Path;

use oleaph_codec::{Order, Reader};
use oleaph_pages::PAGE;
use proptest::prelude::*;

use super::Strata;
use super::changed::Held;
use crate::command::Command;
use crate::command::txn::WriteBatch;
use crate::span::{End, Limit, Span, Window};
use crate::state::{
    Adopted, AnyMedium, Budget, Depth, Entered, Entry, Keys as _, KvState, KvStateOn, Laid,
    Layering, Medium, Memory, Paged, Refreshed, Restrata, Returning, Room, Spans, Stratified as _,
    Stretch, Sure as _, Swept, Versions,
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

/// A refresh of the pages of `state`, done on a copy, and the head of the
/// state as it began.
fn refreshed(state: &mut KvStateOn<AnyMedium>) -> Option<(Refreshed, Vec<u8>)> {
    let mut head = Vec::new();
    state.encode_head(&mut head).unwrap();
    Some((state.refresh()?.run().unwrap(), head))
}

/// Checkpoints the pages of `state` with its head as meta.
fn checkpoint(state: &mut KvStateOn<AnyMedium>) {
    let taken = refreshed(state).unwrap();
    assert!(is_taken(&install(state, taken)), "nothing between");
}

fn is_taken(adopted: &Adopted) -> bool {
    matches!(adopted, Adopted::Taken(_))
}

/// Has `state` take over refreshed pages, and checkpoints them unless they
/// are stale.
fn install(state: &mut KvStateOn<AnyMedium>, (refreshed, head): (Refreshed, Vec<u8>)) -> Adopted {
    let adopted = state.adopt(refreshed).unwrap();
    if !is_taken(&adopted) {
        return adopted;
    }
    let mut checkpoints = state.checkpoints().unwrap();
    let written = checkpoints
        .freeze(head, &oleaph_graph::Partitions::default())
        .unwrap()
        .unwrap()
        .write()
        .unwrap();
    checkpoints.install(written).unwrap();
    adopted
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
    /// Lets memory hold no more than so many bytes from now on, or with
    /// `None` all there is.
    Hold(Option<u64>),
    /// Reads each of these keys, so many times.
    Read(Vec<u8>, u8),
    /// Puts what changed into the pages of a copy.
    Refresh,
    /// Checkpoints the pages of the last such copy, unless they are stale.
    Adopt,
    /// Reads this many keys that memory is to hold next.
    ReadAhead(usize),
    /// Has memory hold what was read so last, unless it is stale.
    Enter,
    /// Loses what is in memory, and opens the state from its checkpoint.
    Lose,
    /// Checkpoints the pages.
    Checkpoint,
    /// Checkpoints the pages, and opens the state from them again.
    Reopen,
    /// Copies the state, to look at once the script is over.
    Share,
}

fn steps() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => proptest::collection::vec((0..16_u8, proptest::option::of(any::<u8>())), 1..6)
            .prop_map(Step::Write),
        1 => proptest::collection::vec((0..17_u8, 0..17_u8), 0..3).prop_map(Step::Page),
        2 => (1..6_u8, 1..4_usize).prop_map(|(steps, keys)| Step::Move(steps, keys)),
        1 => proptest::option::of(0..400_u64).prop_map(Step::Hold),
        2 => (proptest::collection::vec(0..16_u8, 1..5), 1..3_u8)
            .prop_map(|(keys, times)| Step::Read(keys, times)),
        2 => Just(Step::Refresh),
        2 => Just(Step::Adopt),
        2 => (1..6_usize).prop_map(Step::ReadAhead),
        2 => Just(Step::Enter),
        1 => Just(Step::Lose),
        1 => Just(Step::Checkpoint),
        1 => Just(Step::Reopen),
        1 => Just(Step::Share),
    ]
}

/// A bound of a range read: none, or a key with or without it.
type Edge = Option<(bool, Vec<u8>)>;

fn bounds() -> impl Strategy<Value = Edge> {
    proptest::option::of((any::<bool>(), proptest::collection::vec(0..17_u8, 1..3)))
}

/// `edge` as a range's bound: a key included or excluded, or none.
fn bound(edge: &Edge) -> Bound<&[u8]> {
    match edge {
        None => Unbounded,
        Some((true, key)) => Bound::Included(key),
        Some((false, key)) => Bound::Excluded(key),
    }
}

/// What a test writes for `value`: one byte, or, one time in eight, enough
/// to fill a page.
fn value_of(value: u8) -> Vec<u8> {
    let len = if value.is_multiple_of(8) { PAGE } else { 1 };
    vec![value; len]
}

fn batch(writes: &[(u8, Option<u8>)]) -> WriteBatch {
    writes
        .iter()
        .fold(WriteBatch::new(), |batch, (key, value)| match value {
            Some(value) => batch.put([*key], value_of(*value)),
            None => batch.delete([*key]),
        })
}

/// A state whose keys start in memory alone, moved between memory and
/// pages as it goes, by a step at a time.
struct Moving {
    dir: tempfile::TempDir,
    state: KvStateOn<AnyMedium>,
    paged: Spans,
    room: Room,
    /// Pages refreshed and not taken over yet, and what the state held as
    /// that began.
    refreshed: Option<((Refreshed, Vec<u8>), KvState)>,
    /// Keys read to be held in memory, and not held yet.
    returning: Option<Returning>,
    /// The last of them read, and not held yet.
    stretch: Option<Stretch>,
    /// What its checkpoint holds.
    durable: Option<KvState>,
}

impl Moving {
    fn new(kept: u64) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            state: KvStateOn::on(AnyMedium::default(), retention(kept)),
            paged: Spans::default(),
            room: Room::All,
            refreshed: None,
            returning: None,
            stretch: None,
            durable: None,
        }
    }

    /// Checkpoints the pages, if there are any: it holds what `memory`
    /// does.
    fn checkpoint(&mut self, memory: &KvState) {
        if self.has_pages() {
            checkpoint(&mut self.state);
            self.durable = Some(memory.clone());
        }
    }

    /// Checkpoints the pages refreshed last, if they are not stale.
    fn adopt(&mut self) {
        if let Some((refreshed, held)) = self.refreshed.take()
            && is_taken(&install(&mut self.state, refreshed))
        {
            self.durable = Some(held);
        }
    }

    /// One step: given pages, when it has none and some keys go there.
    fn step(&mut self, keys: usize) -> Restrata {
        let layering = Layering::new(&self.paged, budget(keys)).within(self.room);
        let step = self.state.restrata(layering).unwrap();
        if step != Restrata::Unpaged {
            return step;
        }
        let given = Layering::new(&self.paged, budget(keys))
            .within(self.room)
            .with_pages(pages(&self.dir.path().join("pages")));
        self.state.restrata(given).unwrap()
    }

    /// Whether it has pages.
    fn has_pages(&self) -> bool {
        self.dir.path().join("pages").is_dir()
    }

    /// Opens the state again from its checkpoint, if it has one: every key
    /// in pages.
    fn reopen(&mut self) {
        if self.durable.is_none() {
            return;
        }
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
        // Copies, and what each is to hold whatever comes after.
        let mut copies: Vec<(KvStateOn<AnyMedium>, KvState)> = Vec::new();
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
                Step::Hold(bytes) => moving.room = bytes.map_or(Room::All, Room::Bytes),
                Step::Read(keys, times) => {
                    for key in keys.iter().flat_map(|key| std::iter::repeat_n(key, times.into())) {
                        let read = moving.state.get(&[*key]).unwrap();
                        prop_assert_eq!(read, memory.get(&[*key]).sure(), "key {}", key);
                    }
                }
                Step::Refresh => {
                    let refreshed = refreshed(&mut moving.state);
                    moving.refreshed = refreshed.map(|pages| (pages, memory.clone()));
                }
                Step::Adopt => moving.adopt(),
                Step::ReadAhead(keys) => {
                    let layering = Layering::new(&moving.paged, budget(keys)).within(moving.room);
                    let begun = moving.returning.take();
                    let begun = begun.or_else(|| moving.state.returning(layering));
                    moving.stretch = begun.and_then(|mut returning| {
                        let stretch = returning.read(budget(keys)).unwrap()?;
                        moving.returning = Some(returning);
                        Some(stretch)
                    });
                }
                Step::Enter => {
                    if let Some(stretch) = moving.stretch.take() {
                        let _taken = moving.state.enter(stretch);
                    }
                }
                Step::Lose => {
                    moving.reopen();
                    if let Some(durable) = &moving.durable {
                        memory = durable.clone();
                        version = memory.version().get();
                    }
                }
                Step::Checkpoint => moving.checkpoint(&memory),
                Step::Reopen => {
                    moving.checkpoint(&memory);
                    moving.reopen();
                }
                Step::Share => copies.push((moving.state.share(), memory.clone())),
            }
            prop_assert_eq!(everything(&moving.state), everything(&memory), "state at {}", version);
            prop_assert_eq!(moving.state.footprint().unwrap(), memory.footprint().sure(), "footprint at {}", version);
            prop_assert_eq!(moving.state.middle().unwrap(), memory.middle().sure(), "middle at {}", version);
            for bytes in [0, 1, 40, 100, 200, 5000] {
                prop_assert_eq!(moving.state.reaching(bytes).unwrap(), memory.reaching(bytes).sure(), "reaching {}", bytes);
            }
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
                prop_assert_eq!(moving.state.keys.holding(start, end, newest).unwrap(), memory.keys.holding(start, end, newest).sure(), "how many in {:?}..{:?}", start, end);
                for index in 0..4 {
                    prop_assert_eq!(moving.state.keys.nth_holding(start, index, newest).unwrap(), memory.keys.nth_holding(start, index, newest).sure(), "the one at {} from {:?}", index, start);
                }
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
        // It settles, at most a step per key and span besides, and a
        // checkpoint where what changed is all that is left.
        let settled = (0..300).find(|_| {
            let step = moving.step(1);
            if step == Restrata::Unsettled {
                checkpoint(&mut moving.state);
            }
            step == Restrata::Settled
        });
        prop_assert!(settled.is_some(), "settles");
        for (mut copy, mut held) in copies {
            prop_assert_eq!(everything(&copy), everything(&held), "a copy as it was");
            prop_assert!(copy.checkpoints().is_none(), "it takes no checkpoint");
            let next = Version::new(held.version().get().checked_add(1).unwrap());
            let command = Command::Kv(batch(&[(split, Some(1))]));
            let expected = held.apply(next, command.clone()).sure();
            prop_assert_eq!(copy.apply(next, command).unwrap(), expected, "it goes on");
            prop_assert_eq!(everything(&copy), everything(&held), "apart");
        }
        prop_assert_eq!(everything(&moving.state), everything(&memory), "settled");
        prop_assert!(moving.room.holds(moving.state.in_memory().total()), "in its room");
        prop_assert_eq!(moving.state.middle().unwrap(), memory.middle().sure(), "settled middle");
        moving.checkpoint(&memory);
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
        let into = if moving.has_pages() {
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
        if moving.has_pages() {
            // Each half's pages take what changed before the split.
            checkpoint(&mut moving.state);
            let mut right = right;
            checkpoint(&mut right);
            prop_assert_eq!(everything(&moving.state), everything(&memory), "left settled");
            prop_assert_eq!(everything(&right), everything(&right_memory), "right settled");
        }
    }
}

/// Ten keys of a byte each, all in memory over new pages in `dir`, which
/// hold them too.
fn ten_settled(dir: &Path) -> Strata {
    let mut memory = Memory::default();
    for key in 0..10_u8 {
        memory.keep(&[key], one_version(key));
    }
    let mut strata = Strata::over(pages(dir), memory);
    settle(&mut strata);
    strata
}

/// Has the pages of `strata` hold every key as it is.
fn settle(strata: &mut Strata) {
    let refreshed = strata.refresh().unwrap().run().unwrap();
    assert!(is_taken(&strata.adopt(refreshed).unwrap()), "settled");
    while !strata.changed.kept(1).is_empty() {
        let _some = strata.relieve(4).unwrap();
    }
}

/// The newest version of the keys of [`ten_settled`].
const NEWEST: Version = Version::new(1);

fn one_version(value: u8) -> Versions {
    let mut versions = Versions::default();
    versions.write(NEWEST, Some([value].into()));
    versions
}

fn step(moved: &mut Strata, layering: Layering<'_>) -> Restrata {
    moved.restrata(layering, NEWEST).unwrap()
}

/// Moves `strata` until a step moves nothing: what that says.
fn come_to_rest<'a>(strata: &mut Strata, layering: impl Fn() -> Layering<'a>) -> Restrata {
    let mut steps = std::iter::repeat_with(|| step(strata, layering()));
    steps.find(|step| *step != Restrata::Going).unwrap()
}

/// Whether `strata` finds `key`.
fn is_read(strata: &Strata, key: u8) -> bool {
    let read = strata.versions(&[key], Depth::last(NEWEST));
    read.unwrap().is_some()
}

/// The keys `strata` holds in memory, among those of [`ten_settled`].
fn in_memory(strata: &Strata) -> Vec<u8> {
    let kept = |key: &u8| {
        let kept = strata.memory.versions(&[*key], super::IN_MEMORY).sure();
        kept.or_else(|| strata.cache.get(&[*key])).is_some()
    };
    (0..10).filter(kept).collect()
}

/// Keys go into pages and come back to memory a step at a time, a
/// step's budget of keys each, and the spans resident follow.
#[test]
fn spans_move_a_budget_of_keys_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut strata = ten_settled(dir.path());
    let paged = Spans::from(&span(2, 8).unwrap());
    let to = |spans| Layering::new(spans, budget(4));
    assert_eq!(step(&mut strata, to(&paged)), Restrata::Going, "four leave");
    let gone = Span::new([2], End::Before(vec![5, 0])).unwrap();
    let left = Spans::from(Span::FULL).without(&Spans::from(gone));
    assert_eq!(strata.resident(), &left, "up to the fourth");
    assert_eq!(step(&mut strata, to(&paged)), Restrata::Going, "two leave");
    let resident = Spans::from(Span::FULL).without(&paged);
    assert_eq!(strata.resident(), &resident, "the span");
    assert_eq!(in_memory(&strata), [0, 1, 8, 9], "in memory");
    assert_eq!(step(&mut strata, to(&paged)), Restrata::Settled, "settled");

    let none = Spans::default();
    assert_eq!(step(&mut strata, to(&none)), Restrata::Going, "four back");
    assert_eq!(step(&mut strata, to(&none)), Restrata::Going, "the rest");
    assert_eq!(strata.resident(), &Spans::from(Span::FULL), "all");
    assert_eq!(in_memory(&strata).len(), 10, "all in memory");
    assert_eq!(strata.count(), 10, "counted once");
    assert_eq!(step(&mut strata, to(&none)), Restrata::Settled, "settled");
}

/// When memory is to hold less, the keys not read of late leave it, and
/// those read or written stay, wherever they lie; a key read in pages again
/// comes back.
#[test]
fn keys_not_read_of_late_leave_memory() {
    let dir = tempfile::tempdir().unwrap();
    let mut strata = ten_settled(dir.path());
    let none = Spans::default();
    let all = strata.in_memory().keys();
    let half = Layering::new(&none, budget(4)).within(Room::Bytes(all >> 1));
    let layering = || Layering::new(&none, half.budget()).within(half.room());
    for key in [0, 3, 6] {
        assert!(is_read(&strata, key), "key {key}");
    }
    let write = |versions: &mut Versions| *versions = one_version(7);
    strata.write(&[9], NEWEST, write).unwrap();
    assert_eq!(step(&mut strata, layering()), Restrata::Going, "to key 4");
    assert_eq!(in_memory(&strata), [0, 3, 4, 5, 6, 7, 8, 9], "cold ones go");
    assert_eq!(step(&mut strata, layering()), Restrata::Going, "to key 8");
    assert_eq!(in_memory(&strata), [0, 3, 6, 8, 9], "and more");
    assert_eq!(step(&mut strata, layering()), Restrata::Settled, "enough");

    // One read is not enough to come back, two are.
    assert!(is_read(&strata, 1), "in pages");
    assert!(is_read(&strata, 2), "in pages");
    assert!(is_read(&strata, 2), "in pages again");
    assert_eq!(step(&mut strata, layering()), Restrata::Going, "it comes");
    assert_eq!(in_memory(&strata), [0, 2, 3, 6, 8, 9], "key 2 is back");
    assert_eq!(strata.count(), 10, "counted once");
}

/// Keys that changed since the last checkpoint stay in memory however
/// little it is to hold: a checkpoint is wanted first.
#[test]
fn changed_keys_wait_for_a_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let mut memory = Memory::default();
    memory.keep(&[1], one_version(1));
    let mut strata = Strata::over(pages(dir.path()), memory);
    let none = Spans::default();
    let empty = || Layering::new(&none, budget(4)).within(Room::Bytes(0));
    assert_eq!(
        step(&mut strata, empty()),
        Restrata::Unsettled,
        "in no page"
    );
    settle(&mut strata);
    strata
        .write(&[2], NEWEST, |kept| *kept = one_version(2))
        .unwrap();
    assert_eq!(come_to_rest(&mut strata, empty), Restrata::Unsettled);
    assert_eq!(in_memory(&strata), [2], "the changed one");
    settle(&mut strata);
    assert_eq!(come_to_rest(&mut strata, empty), Restrata::Settled);
    assert_eq!(in_memory(&strata), Vec::<u8>::new(), "none");
}

/// Where there is no key, none has to wait for a checkpoint: a replica that
/// no snapshot reached yet cannot take one.
#[test]
fn a_store_with_no_keys_settles_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let paged = Spans::from(Span::FULL);
    let moving = || Layering::new(&paged, budget(4));
    let mut strata = Strata::over(pages(dir.path()), Memory::default());
    assert_eq!(come_to_rest(&mut strata, moving), Restrata::Settled, "none");
    strata.refill(Memory::default(), NEWEST).unwrap();
    assert_eq!(
        come_to_rest(&mut strata, moving),
        Restrata::Settled,
        "again"
    );
}

/// What a store holds under `key`.
fn read(strata: &Strata, key: u8) -> Versions {
    let read = strata.versions(&[key], Depth::whole(NEWEST)).unwrap();
    read.unwrap().into_owned()
}

/// Has `strata` hold `value` under `key`.
fn write(strata: &mut Strata, key: u8, value: u8) {
    let change = |versions: &mut Versions| *versions = one_version(value);
    strata.write(&[key], NEWEST, change).unwrap();
}

/// [`ten_settled`], with every key in pages alone, and then `read` read
/// again and again, so that they are in memory too.
fn ten_in_pages(dir: &Path, read: &[u8]) -> Strata {
    let mut strata = ten_settled(dir);
    let none = Spans::default();
    let to = |room| Layering::new(&none, budget(20)).within(room);
    assert_eq!(
        step(&mut strata, to(Room::Bytes(0))),
        Restrata::Going,
        "all go"
    );
    assert_eq!(in_memory(&strata), Vec::<u8>::new(), "at once");
    assert_eq!(strata.in_memory().keys(), 0, "no byte is left");
    for key in read.iter().chain(read) {
        assert!(is_read(&strata, *key), "key {key}");
    }
    let some = || to(Room::Bytes(1 << 20));
    assert_eq!(come_to_rest(&mut strata, some), Restrata::Settled);
    assert_eq!(in_memory(&strata), read, "those read again");
    strata
}

/// The pages that keys were read from count towards the room too, and take
/// a quarter of it at most; none stays once every key is in memory.
#[test]
fn pages_kept_in_memory_count_towards_the_room() {
    let dir = tempfile::tempdir().unwrap();
    let mut strata = ten_in_pages(dir.path(), &[]);
    let mut checkpoints = strata.checkpoints().unwrap();
    let frozen = checkpoints.freeze(Vec::new(), &oleaph_graph::Partitions::default());
    let written = frozen.unwrap().unwrap().write().unwrap();
    checkpoints.install(written).unwrap();
    let none = Spans::default();
    let to = |room| Layering::new(&none, budget(20)).within(room);
    assert_eq!(read(&strata, 1), one_version(1));
    let taken = strata.in_memory();
    let page = u64::try_from(PAGE).unwrap();
    assert_eq!((taken.keys(), taken.total()), (0, page), "its page");
    let kept = || to(Room::Bytes(4 * page));
    assert_eq!(come_to_rest(&mut strata, kept), Restrata::Settled);
    assert_eq!(strata.in_memory(), taken, "a quarter");
    let less = || to(Room::Bytes(4 * page - 1));
    assert_eq!(come_to_rest(&mut strata, less), Restrata::Settled);
    assert_eq!(strata.in_memory().total(), 0, "it has no room");
    assert_eq!(read(&strata, 1), one_version(1), "read from the file");
    assert_eq!(strata.in_memory().total(), 0, "and not kept");

    let all = || to(Room::All);
    assert_eq!(come_to_rest(&mut strata, all), Restrata::Settled);
    assert_eq!(in_memory(&strata).len(), 10, "all in memory");
    let back = strata.in_memory();
    assert_eq!(back.keys(), back.total(), "no page beside them");
    assert_eq!(Room::All.for_pages(), 16 << 20, "while some are not");
}

/// Keys that changed go into pages as they are when their span does, and so
/// do those written there later: none of them stays in memory, or comes
/// back however often it is read.
#[test]
fn keys_of_paged_spans_lie_in_pages_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut strata = ten_settled(dir.path());
    let paged = Spans::from(&span(2, 8).unwrap());
    let moving = || Layering::new(&paged, budget(4));
    write(&mut strata, 3, 7);
    assert_eq!(come_to_rest(&mut strata, moving), Restrata::Settled);
    assert_eq!(in_memory(&strata), [0, 1, 8, 9], "the span left");
    assert_eq!(read(&strata, 3), one_version(7), "as it was written");
    write(&mut strata, 4, 8);
    settle(&mut strata);
    assert_eq!(in_memory(&strata), [0, 1, 8, 9], "key 4 left too");
    assert_eq!(read(&strata, 4), one_version(8), "as it was written");
    assert!(is_read(&strata, 4), "again");
    assert_eq!(step(&mut strata, moving()), Restrata::Going, "looked at");
    assert_eq!(in_memory(&strata), [0, 1, 8, 9], "and left there");
    assert_eq!(come_to_rest(&mut strata, moving), Restrata::Settled);
    assert_eq!(in_memory(&strata), [0, 1, 8, 9], "it does not come back");
}

/// While most keys in memory changed, sweeping on would drop the few that
/// are read: a checkpoint is wanted. While few did, the sweep goes on.
#[test]
fn a_sweep_goes_on_while_few_keys_changed() {
    for (writes, then) in [
        (1, Restrata::Going),
        (3, Restrata::Going),
        (4, Restrata::Unsettled),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut strata = ten_in_pages(dir.path(), &[5, 6, 7]);
        for key in 0..writes {
            write(&mut strata, key, 7);
        }
        // The first step passes every key, then it starts over.
        assert_eq!(strata.shed(20), then, "{writes} of the keys in memory");
    }
}

/// So many changed keys call for a checkpoint however much room there is.
#[test]
fn a_crowd_of_changed_keys_wants_a_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let mut strata = ten_settled(dir.path());
    for key in 0..super::CROWD {
        strata.changed.mark(&key.to_be_bytes(), Held::Nothing);
    }
    assert_eq!(strata.rest(), Restrata::Settled, "not yet");
    strata.changed.mark(b"another", Held::Nothing);
    assert_eq!(strata.rest(), Restrata::Unsettled, "one more");
}

/// What is swept goes once, wherever it lies, and its copy in memory with
/// it; what is not stays as it is.
#[test]
fn a_sweep_changes_each_key_once_wherever_it_lies() {
    let forget = |gone: u8, changed: u8| {
        move |key: &[u8], versions: &mut Versions| {
            if key == [gone] {
                Swept::Gone
            } else if key == [changed] {
                *versions = one_version(77);
                Swept::Changed
            } else {
                Swept::Same
            }
        }
    };
    let dir = tempfile::tempdir().unwrap();
    let mut strata = ten_settled(dir.path());
    strata.sweep(NEWEST, forget(3, 5)).unwrap();
    assert_eq!(strata.count(), 9, "one went from memory");
    assert!(strata.changed.has(&[3]) && strata.changed.has(&[5]), "told");
    assert!(!strata.changed.has(&[6]), "the others did not change");
    assert_eq!(read(&strata, 5), one_version(77));

    let other = tempfile::tempdir().unwrap();
    let mut paged = ten_in_pages(other.path(), &[4, 5, 6]);
    paged.sweep(NEWEST, forget(4, 5)).unwrap();
    assert_eq!(paged.count(), 9, "one went from pages");
    assert_eq!(in_memory(&paged), [6], "whose copy holds still");
    assert!(!is_read(&paged, 4), "gone");
    assert_eq!(read(&paged, 5), one_version(77));
}

/// The keys with versions to forget are listed wherever they lie, as memory
/// holds them where it does, and no other is.
#[test]
fn the_keys_with_versions_to_forget_are_listed() {
    let written = |of: &[u64]| {
        let mut versions = Versions::default();
        for &version in of {
            versions.write(Version::new(version), Some(Box::from([1])));
        }
        versions
    };
    let mut removed = written(&[1]);
    removed.write(Version::new(4), None);
    let _forgot = removed.forget(Version::new(4));
    let dir = tempfile::tempdir().unwrap();
    let mut paged = pages(dir.path());
    for (key, versions) in [(1, written(&[1])), (2, written(&[1, 3])), (3, removed)] {
        paged.set(&[key], Some(&versions)).unwrap();
    }
    paged.set(&[4], Some(&written(&[1, 2, 3]))).unwrap();
    let mut strata = Strata::from(paged);
    let listed = |of: &Strata| {
        let mut listed = of.listed().unwrap().unwrap();
        listed.sort_unstable();
        listed
            .iter()
            .map(|(key, at)| (key[0], at.get()))
            .collect::<Vec<_>>()
    };
    assert_eq!(listed(&strata), [(2, 3), (3, 4), (4, 2)], "in pages");
    for (key, versions) in [(1, written(&[1, 5])), (4, written(&[5]))] {
        strata
            .write(&[key], Version::new(5), |held| *held = versions)
            .unwrap();
    }
    assert_eq!(listed(&strata), [(1, 5), (2, 3), (3, 4)], "in memory too");
}

/// While pages are refreshed nothing goes into those of the keys, and what
/// memory is to let go of waits; a refresh begun before another is stale.
#[test]
fn pages_wait_while_they_are_refreshed() {
    let dir = tempfile::tempdir().unwrap();
    let mut strata = ten_settled(dir.path());
    let first = strata.refresh().unwrap().run().unwrap();
    let paged = Spans::from(&span(2, 8).unwrap());
    let moving = || Layering::new(&paged, budget(4));
    assert_eq!(
        step(&mut strata, moving()),
        Restrata::Unsettled,
        "none leaves"
    );
    let large = vec![1; PAGE];
    let laid = strata.overlay(b"large", (NEWEST, Some(&large)), |_| {});
    assert_eq!(laid.unwrap(), Laid::Not, "nor does one come");
    let second = strata.refresh().unwrap().run().unwrap();
    let first = strata.adopt(first).unwrap();
    assert!(matches!(first, Adopted::Stale(_)), "the first");
    assert!(is_taken(&strata.adopt(second).unwrap()), "the second");
    assert_eq!(step(&mut strata, moving()), Restrata::Going, "they go on");
}

/// What many keys changed to while pages were refreshed is noted apart from
/// them, and they hold what they did at the start; a few are noted at once.
#[test]
fn keys_changed_while_pages_are_refreshed_trail_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut strata = ten_settled(dir.path());
    let key = |n: u16| [&[3][..], &n.to_be_bytes()].concat();
    let change = |into: &mut Strata, n: u16| {
        let changed = |versions: &mut Versions| *versions = one_version(1);
        into.write(&key(n), NEWEST, changed).unwrap();
    };
    for n in 0..500 {
        change(&mut strata, n);
    }
    let refresh = strata.refresh().unwrap();
    for n in 250..1000 {
        change(&mut strata, n);
    }
    let adopted = strata.adopt(refresh.run().unwrap()).unwrap();
    let Adopted::Behind(trailing) = adopted else {
        panic!("many changed: {adopted:?}");
    };
    for n in (0..10).chain(990..1010) {
        change(&mut strata, n);
    }
    assert!(is_taken(&strata.adopt(trailing.run()).unwrap()), "few did");
    let changed = &strata.changed;
    assert!((10..250).all(|n| changed.is_kept(&key(n))), "as they were");
    let mut since = (0..10).chain(250..1010);
    assert!(
        since.all(|n| changed.has(&key(n)) && !changed.is_kept(&key(n))),
        "the pages hold them no more"
    );
    assert_eq!(changed.held((Unbounded, Unbounded)), 500);
    assert_eq!(strata.count(), 1020, "all there");
    settle(&mut strata);
    assert_eq!(strata.pages.count(), 1020, "and in the pages");
}

/// Keys that go on changing as fast as they are noted do not keep a refresh
/// from ending.
#[test]
fn a_refresh_ends_though_keys_go_on_changing() {
    let dir = tempfile::tempdir().unwrap();
    let mut strata = ten_settled(dir.path());
    let mut refreshed = strata.refresh().unwrap().run().unwrap();
    for round in 0..64 {
        for n in 0..1000_u16 {
            let changed = |versions: &mut Versions| *versions = one_version(1);
            strata.write(&n.to_be_bytes(), NEWEST, changed).unwrap();
        }
        refreshed = match strata.adopt(refreshed).unwrap() {
            Adopted::Behind(trailing) => trailing.run(),
            Adopted::Taken(_) => {
                assert_eq!(round, 1, "as many changed as before");
                return;
            }
            Adopted::Stale(_) => panic!("nothing came between"),
        };
    }
    panic!("it never ended");
}

/// A value that fills pages of its own goes there at once, unless its key
/// is in memory.
#[test]
fn a_large_value_goes_past_memory() {
    let dir = tempfile::tempdir().unwrap();
    let mut strata = Strata::from(pages(dir.path()));
    let large = vec![1; PAGE];
    let laid = strata.overlay(b"a", (NEWEST, Some(&large)), |held| {
        assert_eq!(held, None, "a new key");
    });
    assert_eq!(laid.unwrap(), Laid::Over(None), "into pages");
    let small = strata.overlay(b"b", (NEWEST, Some(b"1")), |_| {});
    assert_eq!(small.unwrap(), Laid::Not, "a small one does not");
    strata.write(b"a", NEWEST, |_| {}).unwrap();
    let changed = strata.overlay(b"a", (NEWEST, Some(&large)), |_| {});
    assert_eq!(changed.unwrap(), Laid::Not, "nor one in memory");
    assert_eq!(strata.count(), 1, "one key");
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

/// A state says what its keys take in memory, and is copied at once while
/// they lie there alone.
#[test]
fn a_state_in_memory_alone_is_copied_with_its_keys() {
    let mut moving = Moving::new(1);
    let command = Command::Kv(batch(&[(1, Some(1)), (9, Some(2))]));
    let _outcome = moving.state.apply(Version::new(1), command).unwrap();
    let bytes = moving.state.footprint().unwrap().bytes();
    assert_eq!(moving.state.in_memory().total(), bytes, "all of them");
    let copy = moving.state.share_in_memory().unwrap();
    assert_eq!(everything(&copy), everything(&moving.state));
    moving.paged = Spans::from(Span::FULL);
    while moving.step(4) != Restrata::Settled {
        checkpoint(&mut moving.state);
    }
    assert_eq!(moving.state.in_memory().keys(), 0, "none of them");
    assert!(moving.state.share_in_memory().is_none(), "over pages");
}

/// It wants pages too once its keys are too many to write whole each time,
/// or for their room.
#[test]
fn memory_takes_pages_as_it_grows() {
    let none = Spans::default();
    let mut memory = Memory::default();
    memory.keep(&[1], one_version(1));
    let bytes = memory.bytes();
    let mut any = AnyMedium::from(memory);
    let layering = |beside, room| Layering::new(&none, budget(1)).beside(beside).within(room);
    let less = bytes.checked_sub(1).unwrap();
    for (beside, room, moved) in [
        (bytes, Room::All, Restrata::Settled),
        (bytes, Room::Bytes(bytes), Restrata::Settled),
        (less, Room::All, Restrata::Unpaged),
        (bytes, Room::Bytes(less), Restrata::Unpaged),
    ] {
        let step = any.restrata(layering(beside, room), NEWEST).unwrap();
        assert_eq!(step, moved, "pages from {beside} bytes on, {room:?}");
    }
    let step = any.restrata(Layering::new(&none, budget(1)), NEWEST);
    assert_eq!(step.unwrap(), Restrata::Settled, "few, unless told");
}

/// The parts of the keys that return to memory hold all of them, whatever the
/// order in which they do.
#[test]
fn keys_return_to_memory_in_parts() {
    let mut moving = Moving::new(1);
    let writes: Vec<_> = (0..40).map(|key| (key, Some(key))).collect();
    let command = Command::Kv(batch(&writes));
    let _outcome = moving.state.apply(Version::new(1), command).unwrap();
    let all = everything(&moving.state);
    moving.paged = Spans::from(Span::FULL);
    while moving.step(4) != Restrata::Settled {
        checkpoint(&mut moving.state);
    }
    let none = Spans::default();
    let whole = moving.state.returning(Layering::new(&none, budget(1)));
    let parts = whole.unwrap().parts(NonZeroUsize::new(3).unwrap()).unwrap();
    assert_eq!(parts.len(), 3, "as many as asked for");
    let mut counts = Vec::new();
    for mut part in parts.into_iter().rev() {
        let mut count = 0_usize;
        while let Some(stretch) = part.read(budget(3)).unwrap() {
            assert_eq!(moving.state.enter(stretch), Entered::Taken);
            count += 1;
        }
        counts.push(count);
    }
    assert!(
        counts.iter().all(|count| *count > 2),
        "about even: {counts:?}"
    );
    let left = moving.state.returning(Layering::new(&none, budget(1)));
    assert!(left.is_none(), "memory holds them all");
    assert_eq!(everything(&moving.state), all);
}

/// Keys read on their way to memory are taken as the pages held them, and
/// not once those changed: a key that changed meanwhile reads as it is now.
#[test]
fn keys_read_apart_enter_memory_unless_the_pages_changed() {
    let mut moving = Moving::new(1);
    let write = |writes: &[(u8, Option<u8>)]| Command::Kv(batch(writes));
    let paged_out = |some: &mut Moving| {
        some.paged = Spans::from(Span::FULL);
        while some.step(4) != Restrata::Settled {
            checkpoint(&mut some.state);
        }
        some.paged = Spans::default();
    };
    let read = |some: &mut Moving| {
        let layering = Layering::new(&some.paged, budget(4));
        let mut returning = some.state.returning(layering)?;
        returning.read(budget(4)).unwrap()
    };
    let first = write(&[(1, Some(1)), (9, Some(2))]);
    let _outcome = moving.state.apply(Version::new(1), first).unwrap();
    paged_out(&mut moving);
    let (early, late) = (read(&mut moving).unwrap(), read(&mut moving).unwrap());
    let second = write(&[(1, Some(3))]);
    let _replaced = moving.state.apply(Version::new(2), second).unwrap();
    let now = everything(&moving.state);
    assert_eq!(moving.state.enter(early), Entered::Taken);
    assert!(moving.state.in_memory().keys() > 0, "both of them");
    assert!(read(&mut moving).is_none(), "no more to read");
    assert_eq!(everything(&moving.state), now);
    paged_out(&mut moving);
    assert_eq!(moving.state.enter(late), Entered::Stale);
    assert_eq!(moving.state.in_memory().keys(), 0, "none of them");
    assert_eq!(everything(&moving.state), now);
}
