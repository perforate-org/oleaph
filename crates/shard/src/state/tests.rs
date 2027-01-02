//! A shard's state, on every medium.

use oleaph_codec::DecodeError;
use oleaph_storage::Sure as _;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_storage::{
    Abort, AnyMedium, AppName, Body, Budget, Call, Calling, Coming, Command, Deadline, Decide,
    Decision, Draft, End, Incoming, Install, Interpret, Interpreted, KvState, Language, Layering,
    Library, Lives, Memory, Method, Moments, Noted, Notes, Op, Outcome, Paged, Prepare, Primary,
    Response, Restrata, Span, Spans, TxnId, Uncut, Unsettled, Version, When, WriteBatch, Writers,
    interpret_with,
};

use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_graph::{
    Answer, Applied as GraphApplied, Change, Ends, Found, GlobalVertexId, GraphRead, Neighbors,
    PAGE, Swap, Tract, Vgp,
};

use super::{
    Admission, Applied, Cursor, Mark, Reading, SHED_STEP, ShardState, ShardStateOn, Taken, Unsplit,
};
use crate::id::{Epoch, ShardId, SpaceId};
use crate::shard::{Shard, Split};

fn put(key: &str) -> Command {
    Command::Kv(WriteBatch::new().put(key, "v"))
}

/// `state` cut into chunks, from its head.
fn chunks(state: &ShardState) -> Vec<Vec<u8>> {
    state
        .chunks_after(None)
        .map(|chunk| chunk.unwrap().0)
        .collect()
}

/// `state` cut into chunks and put back together.
fn reassembled(state: &ShardState) -> Result<ShardState, DecodeError> {
    let chunks = chunks(state);
    ShardState::assemble(chunks.iter().map(Vec::as_slice))
}

/// The chunks of the state `cursor` holds, cut one at a time.
/// Stops after the head and a chunk a key, so a cutter that never ends
/// does not fill memory.
fn cut_held(state: &mut ShardState, cursor: &mut Cursor) -> Result<Vec<Vec<u8>>, Uncut> {
    let most = state.kv().keys().count().saturating_add(2);
    let next = std::iter::from_fn(|| state.next_chunk(cursor).transpose());
    next.map(|chunk| chunk.map(|(bytes, _)| bytes))
        .take(most)
        .collect()
}

/// What keeps a state, as a replica's machine does.
struct Machine<S>(S);

impl<S> AsMut<S> for Machine<S> {
    fn as_mut(&mut self) -> &mut S {
        &mut self.0
    }
}

#[test]
fn a_shared_state_holds_the_shard_and_its_keys() {
    let mut state = ShardState::default();
    let _applied = state.apply(Version::new(1), put("apple")).sure();
    let any = ShardStateOn::new(state.shard().clone(), state.kv().clone().into_medium());
    let shared = any.share();
    assert_eq!(shared.shard(), state.shard());
    assert_eq!(
        shared.kv().get(b"apple").unwrap().as_deref(),
        Some(&b"v"[..])
    );
}

/// Moves `state` to pages in `dir`.
fn to_pages(state: &mut ShardStateOn<AnyMedium>, dir: &Path) {
    let paged = Spans::from(Span::FULL);
    let budget = Budget::new(NonZeroUsize::MIN);
    let layering = Layering::new(&paged, budget).with_pages(Paged::open(dir).unwrap());
    assert_eq!(state.restrata(layering).unwrap(), Restrata::Going);
}

/// How many files `dir` holds, and the directories in it.
fn files(dir: &Path) -> usize {
    let entries = std::fs::read_dir(dir).unwrap();
    let paths = entries.map(|entry| entry.unwrap().path());
    let of = |path: PathBuf| if path.is_dir() { files(&path) } else { 1 };
    paths.map(of).sum()
}

/// A state in pages is cut into a checkpoint of them, of what it holds then:
/// from the start again when its pages were refreshed for another meanwhile.
#[test]
fn a_state_in_pages_is_cut_into_a_checkpoint() {
    let mut state = ShardState::default();
    let _applied = state.apply(Version::new(1), put("apple")).sure();
    let kv = state.kv().clone().into_medium();
    let mut any: ShardStateOn<AnyMedium> = ShardStateOn::new(state.shard().clone(), kv);
    let all = any.kv().footprint().unwrap().bytes();
    assert!(all > 1, "{all} bytes");
    assert_eq!(any.in_memory().total(), all, "in memory alone");
    let copy = any.share_in_memory().unwrap();
    assert_eq!(
        copy.kv().get(b"apple").unwrap(),
        any.kv().get(b"apple").unwrap()
    );

    assert!(!any.has_pages(), "not yet");
    let dir = tempfile::tempdir().unwrap();
    to_pages(&mut any, dir.path());
    assert!(any.has_pages() && any.share_in_memory().is_none());

    let machine = RefCell::new(Machine(any));
    let (mut locks, mut begun) = (0, 0);
    let lock = || {
        locks += 1;
        assert!(locks < 20, "it goes on for ever");
        let mut held = machine.borrow_mut();
        if locks == 2 {
            drop(held.0.kv.refresh());
            let _pear = held.0.apply(Version::new(2), put("pear")).unwrap();
        }
        held
    };
    let took = |held: &Machine<ShardStateOn<AnyMedium>>| {
        begun += 1;
        Some((held.0.kv().version(), Vec::new()))
    };
    let (version, taken) = ShardStateOn::cut(lock, took).unwrap().unwrap();
    assert_eq!((version, begun), (Version::new(2), 2), "taken anew");
    let Taken::Checkpoint(checkpoint) = taken else {
        panic!("no checkpoint: {taken:?}");
    };
    assert_eq!(checkpoint.kv().keys().count(), 2, "both keys");
}

/// The next merge that is due of what `machine` keeps.
fn merging(machine: &RefCell<Machine<ShardStateOn<AnyMedium>>>) -> Option<oleaph_storage::Merging> {
    machine.borrow_mut().0.merging()
}

fn merge_all(machine: &RefCell<Machine<ShardStateOn<AnyMedium>>>) {
    while let Some(merging) = merging(machine) {
        let merged = merging.write_while(&|| Ok(())).unwrap();
        ShardStateOn::merged(|| machine.borrow_mut(), merged).unwrap();
    }
}

/// Has `machine` keep a key more as `version`, and a checkpoint of it.
fn put_and_cut(machine: &RefCell<Machine<ShardStateOn<AnyMedium>>>, version: u64) {
    let put = put(&format!("key {version}"));
    let applied = machine.borrow_mut().0.apply(Version::new(version), put);
    let _put = applied.unwrap();
    let took = |_: &Machine<ShardStateOn<AnyMedium>>| Some(((), Vec::new()));
    let cut = ShardStateOn::cut(|| machine.borrow_mut(), took);
    let ((), taken) = cut.unwrap().unwrap();
    assert!(matches!(taken, Taken::Checkpoint(_)), "{taken:?}");
}

/// A machine that holds nothing, in pages in `dir`.
fn in_pages(dir: &Path) -> RefCell<Machine<ShardStateOn<AnyMedium>>> {
    let empty = ShardState::default();
    let kv = empty.kv().clone().into_medium();
    let mut any: ShardStateOn<AnyMedium> = ShardStateOn::new(empty.shard().clone(), kv);
    to_pages(&mut any, dir);
    RefCell::new(Machine(any))
}

#[test]
fn a_state_in_pages_tells_how_far_its_merges_are_behind() {
    let dir = tempfile::tempdir().unwrap();
    let machine = in_pages(dir.path());
    (1..=40).for_each(|version| put_and_cut(&machine, version));
    let strain = machine.borrow_mut().0.strain();
    assert!(strain > 500, "{strain} of 40 files, where 24 are many");
    merge_all(&machine);
    assert_eq!(machine.borrow_mut().0.strain(), 0);
}

/// The files its checkpoints leave are merged, and those merged go.
#[test]
fn a_state_in_pages_cut_often_keeps_few_files() {
    let dir = tempfile::tempdir().unwrap();
    let machine = in_pages(dir.path());
    let mut most = 0;
    for version in 1..=40 {
        put_and_cut(&machine, version);
        merge_all(&machine);
        most = most.max(files(dir.path()));
    }
    assert!(most < 20, "{most} files");
}

/// Its graph leaves memory for the checkpoint, not for a file of its own, and
/// the next checkpoint goes where the pages are by then.
#[test]
fn a_state_in_pages_finds_its_graph_in_its_checkpoint_and_goes_where_they_are_moved() {
    let mut state = ShardState::default();
    let _vertex = vertex(&mut state, 1, 1);
    let kv = state.kv().clone().into_medium();
    let mut any: ShardStateOn<AnyMedium> = ShardStateOn::new(state.shard().clone(), kv);
    any.hold_graph(state.graph().clone());
    let root = tempfile::tempdir().unwrap();
    let (from, to) = (root.path().join("from"), root.path().join("to"));
    to_pages(&mut any, &from);
    let machine = RefCell::new(Machine(any));
    let cut = || {
        let took = |_: &Machine<ShardStateOn<AnyMedium>>| Some(((), Vec::new()));
        let cut = ShardStateOn::cut(|| machine.borrow_mut(), took);
        let ((), taken) = cut.unwrap().unwrap();
        assert!(matches!(taken, Taken::Checkpoint(_)), "{taken:?}");
    };
    cut();
    let aside = tempfile::tempdir().unwrap();
    let swap = Arc::new(Swap::new(aside.path()).unwrap());
    let whole = machine.borrow().0.graph_in_memory();
    // What was looked at of late stays the first time.
    for _ in 0..2 {
        ShardStateOn::shed_graph(|| machine.borrow_mut(), (&swap, 0)).unwrap();
    }
    assert!(machine.borrow().0.graph_in_memory() < whole, "it left");
    assert_eq!(swap.size().unwrap(), 0, "for the checkpoint has it");

    std::fs::rename(&from, &to).unwrap();
    machine.borrow_mut().0.moved(&from, &to);
    let applied = machine.borrow_mut().0.apply(Version::new(2), put("pear"));
    let _put = applied.unwrap();
    cut();
    assert!(!from.exists(), "nothing is written where they were");
}

#[test]
fn a_held_state_is_cut_with_its_graph_as_it_was_held() {
    let mut state = ShardState::default();
    let _applied = state.apply(Version::new(1), put("apple")).sure();
    let _vertex = vertex(&mut state, 2, 5);
    let chunks = chunks(&state);
    assert_eq!(chunks.len(), 3, "its head, its keys and its pages");
    let mut cursor = state.hold().unwrap();
    let mut cut = Vec::new();
    cut.push(state.next_chunk(&mut cursor).unwrap().unwrap().0);
    // The graph changes while the state is cut: the cut does not.
    let _later = vertex(&mut state, 3, 7);
    cut.extend(cut_held(&mut state, &mut cursor).unwrap());
    assert_eq!(cut, chunks, "as it was when held");
    assert_eq!(
        ShardState::assemble(cut.iter().map(Vec::as_slice))
            .unwrap()
            .graph()
            .held()
            .collect::<Vec<_>>(),
        [Tract::EVERY]
    );
}

#[test]
fn a_state_of_many_chunks_is_cut_into_them_all() {
    let mut state = ShardState::default();
    for (version, key) in (1..).zip(0..48_u8) {
        let batch = WriteBatch::new().put(vec![key], vec![key; 64 << 10]);
        let _applied = state
            .apply(Version::new(version), Command::Kv(batch))
            .sure();
    }
    let chunks = chunks(&state);
    assert!(chunks.len() > 2, "its head and several: {}", chunks.len());
    let machine = RefCell::new(Machine(state));
    let refused = ShardState::cut(|| machine.borrow_mut(), |_| None::<((), Vec<u8>)>);
    assert!(refused.unwrap().is_none(), "not to be taken now");
    let cut = ShardState::cut(|| machine.borrow_mut(), |_| Some(((), Vec::new())));
    let ((), taken) = cut.unwrap().unwrap();
    assert!(
        matches!(&taken, Taken::Chunks(them) if them.iter().map(|(chunk, _)| chunk).eq(&chunks)),
        "cut as it cuts: {taken:?}"
    );
    let copied = ShardState::copy(
        || machine.borrow_mut(),
        |_| Vec::new(),
        |copied, chunk| {
            copied.push(chunk);
            Ok(())
        },
    );
    assert_eq!(copied.unwrap(), chunks, "copied as it cuts");
}

#[test]
fn a_state_that_splits_while_it_is_copied_is_copied_again() {
    let mut state = ShardState::default();
    for (version, key) in (1..).zip(["apple", "zebra"]) {
        let _applied = state.apply(Version::new(version), put(key)).sure();
    }
    let machine = RefCell::new(Machine(state));
    let mut takes = 0;
    let copied = ShardState::copy(
        || machine.borrow_mut(),
        |_| {
            takes += 1;
            Vec::new()
        },
        |copied, chunk| {
            copied.push(chunk);
            // It splits once: no split of the same epoch applies after.
            let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
            let mut machine = machine.borrow_mut();
            let _split = machine.0.split(&split, Memory::default()).sure();
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(takes, 2, "begun again");
    assert_eq!(copied, chunks(&machine.borrow().0), "the half it is now");
    let failed = ShardState::copy(
        || machine.borrow_mut(),
        |_| (),
        |(), _| Err(std::io::Error::other("full")),
    );
    assert!(failed.is_err(), "nowhere to put it");
}

#[test]
fn a_held_state_cuts_as_it_was_while_entries_apply() {
    let mut state = ShardState::default();
    for (version, key) in (1..).zip(["apple", "banana", "cherry"]) {
        let _applied = state.apply(Version::new(version), put(key)).sure();
    }
    let then = state.clone();
    let mut cursor = state.hold().unwrap();
    let mut chunks = chunks(&then).into_iter();
    assert_eq!(
        state
            .next_chunk(&mut cursor)
            .unwrap()
            .map(|(chunk, _)| chunk),
        chunks.next(),
        "the head as it was"
    );
    for (version, key) in (4..).zip(["apple", "date"]) {
        let _applied = state.apply(Version::new(version), put(key)).sure();
    }
    assert_eq!(
        cut_held(&mut state, &mut cursor).unwrap(),
        chunks.collect::<Vec<_>>(),
        "the keys as they were"
    );
    assert_eq!(state.next_chunk(&mut cursor).unwrap(), None, "done");
}

#[test]
fn a_state_held_again_moves_the_first_hold_on() {
    let mut state = ShardState::default();
    let _applied = state.apply(Version::new(1), put("apple")).sure();
    let mut first = state.hold().unwrap();
    assert!(state.next_chunk(&mut first).unwrap().is_some(), "its head");
    let _later = state.apply(Version::new(2), put("banana")).sure();
    let mut second = state.hold().unwrap();
    assert!(
        matches!(state.next_chunk(&mut first), Err(Uncut::Moved)),
        "the first"
    );
    assert_eq!(
        cut_held(&mut state, &mut second).unwrap(),
        chunks(&state),
        "the second cuts"
    );
}

#[test]
fn a_split_or_a_new_state_moves_a_held_state_on() {
    let mut state = ShardState::default();
    let _applied = state.apply(Version::new(1), put("apple")).sure();
    let mut cursor = state.hold().unwrap();
    assert!(state.next_chunk(&mut cursor).unwrap().is_some(), "its head");
    let mut replaced = ShardState::default();
    assert!(
        matches!(replaced.next_chunk(&mut cursor), Err(Uncut::Moved)),
        "replaced"
    );
    let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
    let (_halves, _right) = state.split(&split, Memory::default()).sure().unwrap();
    assert!(
        matches!(state.next_chunk(&mut cursor), Err(Uncut::Moved)),
        "split"
    );
}

/// The key `change` noted, as written or as what it takes.
fn change_key(change: Noted<'_>) -> Vec<u8> {
    match change {
        Noted::Key(key, _) | Noted::Took(key, ..) | Noted::Put(_, key, _) => key.to_vec(),
        other @ (Noted::Txn(_) | _) => panic!("a key: {other:?}"),
    }
}

#[test]
fn applying_notes_the_keys_it_writes_and_no_others() {
    let mut state = ShardState::default();
    let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
    let (_halves, _right) = state.split(&split, Memory::default()).sure().unwrap();
    let mut noted = Vec::new();
    let applied = state
        .apply_noting(Version::new(1), Deadline::ZERO, put("apple"), |change| {
            noted.push(change_key(change));
        })
        .sure();
    assert_eq!(
        applied,
        Applied::Data(Outcome::Committed(Version::new(1))),
        "applied"
    );
    let apple = || b"apple".to_vec();
    let told = "what it took, what it holds, and that it wrote";
    assert_eq!(noted, [apple(), apple(), apple()], "{told}");
    noted.clear();
    let misrouted = state
        .apply_noting(Version::new(2), Deadline::ZERO, put("melon"), |change| {
            noted.push(change_key(change));
        })
        .sure();
    assert!(
        matches!(misrouted, Applied::Misrouted(_)),
        "outside the span"
    );
    assert!(noted.is_empty(), "nothing written, nothing noted");
}

/// What was told of last, of each key, and of all else, and how many threads
/// told of their own.
#[derive(Default, Debug)]
struct Wrote {
    told: BTreeMap<Vec<u8>, String>,
    threads: usize,
}

impl Notes for Wrote {
    fn note(&mut self, noted: Noted<'_>) {
        let told = format!("{noted:?}");
        let about = if let Noted::Key(key, _) = noted {
            key.to_vec()
        } else {
            told.clone().into_bytes()
        };
        let _before = self.told.insert(about, told);
    }

    fn join(&mut self, mut later: Self) {
        self.told.append(&mut later.told);
        self.threads = self.threads.checked_add(1).unwrap();
    }
}

#[test]
fn commands_apply_in_lanes_as_one_after_another() {
    let span = Span::new("b", End::Before(b"y".to_vec())).unwrap();
    let shard = Shard::new(SpaceId::DEFAULT, ShardId::new(1), span, Epoch::new(1));
    let mut serial = ShardState::new(shard, KvState::default());
    let mut laned = serial.clone();
    let hands = NonZeroUsize::new(4).unwrap();
    let mut commands: Vec<_> = (0..1000_u64)
        .map(|n| {
            let head = char::from(b"abcdefghijklmnopqrstuvwxyz"[usize::try_from(n % 26).unwrap()]);
            (Version::new(n + 1), put(&format!("{head}{n}")))
        })
        .collect();
    // One that is not of keys alone falls between.
    commands[500].1 = Command::Tick;
    let moment = Deadline::from_millis(7);
    let (mut in_turn, mut apart) = (Wrote::default(), Wrote::default());
    let expected: Vec<_> = commands
        .iter()
        .map(|(version, command)| {
            let noted = |noted: Noted<'_>| in_turn.note(noted);
            serial
                .apply_owing((*version, moment), command.clone(), noted)
                .sure()
        })
        .collect();
    let coming = commands.into_iter();
    let coming = coming.map(|(version, command)| (version, Coming::Command(command)));
    let applied = laned
        .apply_apart(moment, coming.collect(), hands, &mut apart)
        .sure()
        .unwrap();
    assert_eq!(applied, expected);
    assert_eq!(apart.threads, 4, "two for those before the tick and after");
    assert!(matches!(applied[0], Applied::Misrouted(_)), "a0 is outside");
    serial.forget_owed(|noted| in_turn.note(noted)).sure();
    laned.forget_apart(hands, &mut apart).sure();
    assert_eq!(apart.told, in_turn.told);
    assert_eq!(laned, serial);
}

#[test]
fn a_split_hands_the_right_half_over() {
    let mut state = ShardState::default();
    for (version, key) in (1..).zip(["apple", "melon", "zucchini"]) {
        let applied = state.apply(Version::new(version), put(key)).sure();
        assert_eq!(
            applied,
            Applied::Data(Outcome::Committed(Version::new(version))),
            "{key}"
        );
    }
    let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
    let (halves, right) = state.split(&split, Memory::default()).sure().unwrap();
    assert_eq!(state.shard(), halves.left(), "left");
    assert_eq!(right.shard(), halves.right(), "right");
    assert_eq!(state.kv().iter().count(), 1, "left keys");
    assert_eq!(right.kv().iter().count(), 2, "right keys");
    assert_eq!(right.kv().version(), Version::new(3), "same version");
    assert_eq!(
        state.split(&split, Memory::default()).sure(),
        Err(Unsplit::Misfit(halves.left().clone())),
        "a stale split"
    );
    assert_eq!(
        state.apply(Version::new(4), put("melon")).sure(),
        Applied::Misrouted(halves.left().clone()),
        "a key it gave away"
    );
    assert_eq!(state.kv().version(), Version::new(3), "nothing applied");
    assert_eq!(reassembled(&state), Ok(state.clone()), "left roundtrips");
    assert_eq!(reassembled(&right), Ok(right), "right roundtrips");
}

/// A vertex added to `vgp` of `state` at `version`.
fn vertex(state: &mut ShardState, version: u64, vgp: u32) -> GlobalVertexId {
    let applied = state
        .apply(
            Version::new(version),
            Command::Graph(Change::AddNode {
                vgp: Vgp::new(vgp),
                labels: Vec::new(),
            }),
        )
        .sure();
    let Applied::Data(Outcome::Graphed {
        answer: Answer::Applied(GraphApplied::Added(vertex)),
        ..
    }) = applied
    else {
        panic!("a vertex is added: {applied:?}");
    };
    vertex
}

#[test]
fn a_graph_leaves_memory_a_few_pages_at_a_time() {
    let mut state = ShardState::default();
    for version in 1..60_000 {
        let _vertex = vertex(&mut state, version, 1);
    }
    let dir = tempfile::tempdir().unwrap();
    let swap = Arc::new(Swap::new(dir.path()).unwrap());
    let whole = state.graph_in_memory();
    let step = u64::try_from(SHED_STEP * PAGE).unwrap();
    assert!(whole > 2 * step, "{whole} takes more than one step");
    let machine = RefCell::new(Machine(state));
    let shed = |room| {
        let mut locked = 0;
        let lock = || {
            locked += 1;
            machine.borrow_mut()
        };
        ShardState::shed_graph(lock, (&swap, room)).unwrap();
        (locked, machine.borrow().0.graph_in_memory())
    };
    assert_eq!(shed(whole), (1, whole), "it has room");
    assert_eq!(shed(0), (2, whole), "what was looked at of late stays");
    let (locked, left) = shed(0);
    assert!(left < step, "{left} of {whole}");
    assert!(locked > 2, "locked {locked} times");
}

#[test]
fn a_copy_in_memory_holds_the_graph_too() {
    let mut state = ShardState::default();
    let _applied = state.apply(Version::new(1), put("apple")).sure();
    let _vertex = vertex(&mut state, 2, 1);
    assert_eq!(state.to_memory().sure(), state);
}

#[test]
fn states_that_differ_in_one_part_are_not_the_same() {
    let state = ShardState::default();
    let mut graph = state.clone();
    let _low = vertex(&mut graph, 1, 1);
    let mut keys = state.clone();
    let _applied = keys.apply(Version::new(1), put("apple")).sure();
    // The graph's change moved its keys to a version too.
    let moved = ShardState {
        graph: oleaph_graph::Partitions::default(),
        ..graph.clone()
    };
    assert_ne!(graph, moved, "another graph");
    assert_ne!(keys, state, "other keys");
    let mut shard = state.clone();
    shard.shard = Shard::whole(SpaceId::new(7), ShardId::new(3));
    assert_ne!(shard, state, "another shard");
    // What it remembers of its graph is no part of it.
    let forgot = ShardState {
        past: oleaph_graph::Past::since(1),
        ..graph.clone()
    };
    assert_eq!(forgot, graph);
}

#[test]
fn a_graph_changes_at_its_version_and_its_partitions_split_by_number() {
    let mut state = ShardState::default();
    let (low, high) = (vertex(&mut state, 1, 1), vertex(&mut state, 2, 9000));
    let follows = EdgeLabel::new(0);
    let edge = Command::Graph(Change::AddEdge(Ends::new(low, follows, high)));
    assert_eq!(
        state.apply(Version::new(3), edge).sure(),
        Applied::Data(Outcome::Graphed {
            at: Version::new(3),
            answer: Answer::Applied(GraphApplied::Linked),
        })
    );
    assert_eq!(state.kv().version(), Version::new(3), "the keys moved on");
    let missing = GlobalVertexId::new(Vgp::new(1), lara_graph::NodeId::new(7));
    let refused = Command::Graph(Change::AddEdge(Ends::new(low, follows, missing)));
    assert!(
        matches!(
            state.apply(Version::new(4), refused).sure(),
            Applied::Data(Outcome::Graphed {
                answer: Answer::Refused(_),
                ..
            })
        ),
        "a refused change still takes its version"
    );
    assert_eq!(state.kv().version(), Version::new(4));

    let middle = oleaph_storage::group::beside(Vgp::new(8192));
    let split = Split::new(middle.to_vec(), ShardId::new(2), Epoch::ZERO);
    let (_halves, right) = state.split(&split, Memory::default()).sure().unwrap();
    let half = |first, last| Tract::new(Vgp::new(first), last).unwrap();
    let left_half = half(0, Vgp::new(8191));
    assert_eq!(state.graph().held().collect::<Vec<_>>(), [left_half]);
    let right_half = half(8192, Vgp::LAST);
    assert_eq!(right.graph().held().collect::<Vec<_>>(), [right_half]);
    assert_eq!(
        state
            .graph()
            .neighbors(low, follows, Direction::Outgoing)
            .unwrap(),
        [high],
        "the half that leaves stays on the left"
    );
    assert_eq!(
        right
            .graph()
            .neighbors(high, follows, Direction::Incoming)
            .unwrap(),
        [low],
        "the half that enters goes right"
    );
    let elsewhere = Command::Graph(Change::AddNode {
        vgp: Vgp::new(9000),
        labels: Vec::new(),
    });
    assert!(
        matches!(
            state.apply(Version::new(5), elsewhere).sure(),
            Applied::Misrouted(_)
        ),
        "a partition it gave away"
    );
    let any = ShardStateOn::new(state.shard().clone(), state.kv().clone().into_medium());
    let mut graphed = any.share();
    assert!(
        graphed.graph().held().next().is_none(),
        "a new state has no graph"
    );
    graphed.graph = state.graph().clone();
    assert_eq!(
        graphed.share().graph(),
        state.graph(),
        "a copy shares the graph"
    );
}

#[test]
fn a_graph_reads_as_of_a_moment_while_its_replica_held_it() {
    let mut state = ShardState::default();
    let (low, high) = (vertex(&mut state, 1, 1), vertex(&mut state, 2, 9000));
    let follows = EdgeLabel::new(0);
    let apply = |on: &mut ShardState, version, moment, command| {
        let version = Version::new(version);
        let applied = on.apply_noting(version, Deadline::from_millis(moment), command, |_| {});
        assert!(matches!(applied.sure(), Applied::Data(_)), "at {version}");
    };
    let ends = Ends::new(low, follows, high);
    apply(&mut state, 3, 20, Command::Graph(Change::AddEdge(ends)));
    apply(&mut state, 4, 30, Command::Graph(Change::RemoveEdge(ends)));
    apply(&mut state, 5, 40, put("a"));
    let as_of = |on: &ShardState, moment, read| {
        Reading::from(on).graph_as_of(Deadline::from_millis(moment), &GraphRead::Neighbors(read))
    };
    let found = |found| Ok(Ok(Found::Neighbors(found)));
    let out = Neighbors::new(low, follows, Direction::Outgoing);
    assert_eq!(as_of(&state, 19, out), found(vec![]), "before the edge");
    assert_eq!(as_of(&state, 20, out), found(vec![high]), "with it");
    assert_eq!(as_of(&state, 30, out), found(vec![]), "once removed");
    let degrees = Reading::from(&state).degrees_as_of(
        Deadline::from_millis(20),
        &[low, high],
        (follows, Direction::Outgoing),
    );
    assert_eq!(degrees, Ok(Ok(vec![1, 0])), "of both at once");
    let labeled = Reading::from(&state).carry_as_of(
        Deadline::from_millis(20),
        &[low, high],
        NodeLabel::new(9),
    );
    assert_eq!(labeled, Ok(vec![false, false]), "neither has the label");
    let closed = Deadline::from_millis(40).before();
    assert_eq!(as_of(&state, 40, out), Err(Unsettled::Open { closed }));

    let chunks = state.chunks_after(None).collect::<Result<Vec<_>, _>>();
    let chunks = chunks.unwrap();
    let restored = ShardState::assemble(chunks.iter().map(|(chunk, _)| chunk.as_slice())).unwrap();
    assert_eq!(restored, state, "the past is no part of the state");
    let forgotten = Err(Unsettled::Forgotten);
    assert_eq!(as_of(&restored, 20, out), forgotten, "before it began");
    let mut restored = restored;
    apply(&mut restored, 6, 50, put("a"));
    assert_eq!(as_of(&restored, 40, out), found(vec![]), "since");

    let middle = oleaph_storage::group::beside(Vgp::new(8192));
    let split = Split::new(middle.to_vec(), ShardId::new(2), Epoch::ZERO);
    let halves = state.split(&split, Memory::default());
    let (_halves, right) = halves.sure().unwrap();
    assert_eq!(as_of(&state, 20, out), found(vec![high]), "the left half");
    let into = Neighbors::new(high, follows, Direction::Incoming);
    assert_eq!(as_of(&right, 20, into), found(vec![low]), "the right");
}

#[test]
fn a_state_kept_here_is_put_back_without_checking_its_graph_whole() {
    let mut state = ShardState::default();
    let (from, to) = (vertex(&mut state, 1, 1), vertex(&mut state, 2, 1));
    let ends = Ends::new(from, EdgeLabel::new(1), to);
    let applied = state.apply(Version::new(3), Command::Graph(Change::AddEdge(ends)));
    assert!(matches!(applied.sure(), Applied::Data(_)));
    let mut cut = chunks(&state);
    let kept = |chunks: &[Vec<u8>]| ShardState::assemble_kept(chunks.iter().map(Vec::as_slice));
    let foreign = |chunks: &[Vec<u8>]| ShardState::assemble(chunks.iter().map(Vec::as_slice));
    assert_eq!(kept(&cut), Ok(state.clone()), "it is the same");
    // Damage of its edges, which the checksum of what is kept would tell.
    let lens: Vec<usize> = cut.iter().map(Vec::len).collect();
    let mut bytes = lens
        .iter()
        .enumerate()
        .flat_map(|(of, len)| (0..*len).step_by(13).map(move |at| (of, at)));
    let told_apart = bytes.any(|(of, at)| {
        cut[of][at] ^= 1;
        let apart = foreign(&cut).is_err() && kept(&cut).is_ok();
        cut[of][at] ^= 1;
        apart
    });
    assert!(told_apart, "both check as much");
}

/// A handler that puts `1` at the key its request's body names, as
/// the key is.
struct Putting;

impl Interpret for Putting {
    fn interpret(
        &self,
        _body: Body<'_>,
        _call: &Call,
        _session: &mut Calling<'_, '_>,
    ) -> Interpreted {
        Interpreted::Failed(b"a handler only".to_vec())
    }

    fn register(&self, _code: &[u8]) -> Result<Library, String> {
        Err("no libraries".to_owned())
    }

    fn visit(
        &self,
        _body: Body<'_>,
        _call: &Call,
        incoming: Incoming,
        session: &mut Calling<'_, '_>,
    ) -> Result<Response, Vec<u8>> {
        let (_, _, _, key) = incoming.into_parts();
        let put = Op::Put {
            key,
            value: b"1".to_vec(),
            when: When::Always,
            lives: Lives::AsBefore,
        };
        match session.run(&put) {
            Ok(Ok(_)) => Ok(Response::new(204, Vec::new(), Vec::new())),
            Ok(Err(_)) | Err(_) => Err(b"refused".to_vec()),
        }
    }
}

/// A shard of `span` that installed a handler that puts what its
/// request names as the app `notes`, granted `grants`.
fn handling(span: Span, grants: &str) -> ShardState {
    let _given = interpret_with(Language::Wasm, Arc::new(Putting));
    let shard = Shard::new(SpaceId::DEFAULT, ShardId::FIRST, span, Epoch::ZERO);
    let mut state = ShardStateOn::new(shard, KvState::default().into_medium());
    let notes: AppName = "notes".parse().unwrap();
    let installs = [
        Install::App {
            app: notes.clone(),
            body: b"putting".to_vec(),
        },
        Install::Grants {
            app: notes,
            grants: grants.parse().unwrap(),
        },
    ];
    for (version, install) in (1..).zip(installs) {
        let _installed = state
            .apply(Version::new(version), Command::Install(install))
            .sure();
    }
    state
}

/// The call of the handler of `notes` with a request to put `key`.
fn putting(key: &str) -> Command {
    let incoming = Incoming::new(Method::Post, "/", Vec::new(), key.as_bytes().to_vec());
    Command::Call(Call::web("notes".parse::<AppName>().unwrap(), &incoming).unwrap())
}

#[test]
fn a_handler_reaches_the_keys_its_grants_open_on_its_shard() {
    let mut state = handling(Span::FULL, "write:objects/");
    let applied = state.apply(Version::new(3), putting("objects/a")).sure();
    assert!(
        matches!(applied, Applied::Data(Outcome::Called { .. })),
        "{applied:?}"
    );
    assert_eq!(
        state.kv().get(b"objects/a").unwrap().as_deref(),
        Some(&b"1"[..])
    );
    assert_eq!(
        state.apply(Version::new(4), putting("users/a")).sure(),
        Applied::Data(Outcome::Aborted(Abort::Undeclared(b"users/a".to_vec()))),
        "no grant opens it"
    );
    let left = Span::new(Vec::new(), End::Before(b"objects/b".to_vec())).unwrap();
    let mut split = handling(left, "write:objects/");
    assert_eq!(
        split.apply(Version::new(3), putting("objects/a")).sure(),
        Applied::Data(Outcome::Aborted(Abort::Undeclared(b"objects/a".to_vec()))),
        "the grant's keys lie partly on another shard"
    );
}

#[test]
fn a_write_is_admitted_inside_the_span_and_clear_of_locks() {
    let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
    let mut state = ShardState::new(
        Shard::new(SpaceId::DEFAULT, ShardId::FIRST, span, Epoch::ZERO),
        KvState::default(),
    );
    let write = |key: &str| WriteBatch::new().put(key, "v");
    assert_eq!(state.admits(&write("apple")), Admission::Applies);
    assert_eq!(state.admits(&write("zucchini")), Admission::Misrouted);
    let mut draft = Draft::new(state.kv().version());
    draft.put("apple", "v");
    let prepare = Prepare::alone(
        TxnId::new(1),
        Primary::new(SpaceId::DEFAULT, "apple"),
        Deadline::ZERO,
        draft.into_part(SpaceId::DEFAULT),
    );
    let _prepared = state
        .apply(Version::new(1), Command::Prepare(prepare.unwrap()))
        .sure();
    assert_eq!(state.admits(&write("apple")), Admission::Locked);
    assert_eq!(state.admits(&write("banana")), Admission::Applies);
    assert_eq!(
        state
            .apply(Version::new(2), Command::Kv(write("apple")))
            .sure(),
        Applied::Data(Outcome::Aborted(
            state.kv().blocks(&write("apple")).unwrap()
        )),
        "as it applies"
    );
}

#[test]
fn a_write_is_not_admitted_where_only_apps_write() {
    let mut state = ShardState::default();
    let write = WriteBatch::new().put("apple", "v");
    let _guarded = state
        .apply(
            Version::new(1),
            Command::Install(Install::Writers(Writers::Apps)),
        )
        .sure();
    assert_eq!(state.admits(&write), Admission::Guarded);
    assert_eq!(
        state.apply(Version::new(2), Command::Kv(write)).sure(),
        Applied::Data(Outcome::Aborted(Abort::Guarded)),
        "as it applies"
    );
}

#[test]
fn a_split_waits_for_a_prepared_transaction() {
    let mut state = ShardState::default();
    let mut draft = Draft::new(state.kv().version());
    draft.put("zucchini", "v");
    let prepare = Prepare::alone(
        TxnId::new(1),
        Primary::new(SpaceId::DEFAULT, "zucchini"),
        Deadline::ZERO,
        draft.into_part(SpaceId::DEFAULT),
    );
    let prepare = Command::Prepare(prepare.unwrap());
    let prepared = state.apply(Version::new(1), prepare).sure();
    assert_eq!(
        prepared,
        Applied::Data(Outcome::Prepared {
            version: Version::new(0),
            moments: Moments::past(Deadline::ZERO)
        }),
        "prepared"
    );
    let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
    assert_eq!(
        state.split(&split, Memory::default()).sure(),
        Err(Unsplit::Locked),
        "locked"
    );
    assert_eq!(state.shard(), &Shard::first(), "unchanged");
    let decide = Command::Decide(Decide::new(
        TxnId::new(1),
        Primary::new(SpaceId::DEFAULT, "zucchini"),
        Deadline::ZERO,
        Decision::Commit(Moments::since(Deadline::ZERO)),
    ));
    let _committed = state.apply(Version::new(2), decide).sure();
    let (_halves, right) = state.split(&split, Memory::default()).sure().unwrap();
    assert!(
        right.kv().get(b"zucchini").sure().is_some(),
        "split once decided"
    );
    assert_eq!(
        Applied::from(Unsplit::Locked),
        Applied::Locked,
        "an entry that waits"
    );
}

#[test]
fn a_state_with_a_key_outside_its_span_does_not_decode() {
    let mut kv = KvState::default();
    let _outcome = kv.apply(Version::new(1), put("z")).sure();
    let span = Span::new("", End::Before(b"m".to_vec())).unwrap();
    let state = ShardState::new(
        Shard::new(SpaceId::DEFAULT, ShardId::FIRST, span, Epoch::ZERO),
        kv,
    );
    assert_eq!(reassembled(&state), Err(DecodeError::Invalid), "outside");
    let mut straddling = state.kv().clone();
    let _inside = straddling.apply(Version::new(2), put("a")).sure();
    let state = ShardState::new(state.shard().clone(), straddling);
    assert_eq!(
        reassembled(&state),
        Err(DecodeError::Invalid),
        "the first key inside, the last outside"
    );
}

#[test]
fn a_state_put_back_together_from_its_chunks_is_the_same() {
    let mut state = ShardState::default();
    let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
    let (_halves, _right) = state.split(&split, Memory::default()).sure().unwrap();
    for (version, key) in (1..).zip(["apple", "banana", "cherry"]) {
        let _applied = state.apply(Version::new(version), put(key)).sure();
    }
    assert_eq!(reassembled(&state), Ok(state), "the same");
}

/// Chunks cut again after a chunk's last key go on as they were cut
/// the first time, and end where they ended.
#[test]
fn chunks_cut_after_a_chunk_go_on_as_they_were() {
    let mut state = ShardState::default();
    let write = (0_u32..8000).fold(WriteBatch::new(), |batch, key| {
        batch.put(key.to_be_bytes(), [5; 1024])
    });
    let _put = state.apply(Version::new(1), Command::Kv(write)).sure();
    let (_, _) = (vertex(&mut state, 2, 5), vertex(&mut state, 3, 9));
    let cut: Vec<(Vec<u8>, Mark)> = state.chunks_after(None).map(Result::unwrap).collect();
    assert!(
        cut.len() > 5,
        "the head, several chunks of keys, two of pages"
    );
    assert!(
        matches!(cut.last(), Some((_, Mark::Pages(_)))),
        "the pages come last"
    );
    assert_eq!(reassembled(&state), Ok(state.clone()), "and come back");
    assert_eq!(
        cut.iter()
            .map(|(chunk, _)| chunk.clone())
            .collect::<Vec<_>>(),
        chunks(&state),
        "as chunks_after cuts them"
    );
    assert_eq!(cut.first().map(|(_, end)| end), Some(&Mark::Head));
    for (at, (_, last)) in cut.iter().enumerate() {
        let next: Vec<_> = state.chunks_after(Some(last)).map(Result::unwrap).collect();
        assert_eq!(next, cut[at + 1..], "after chunk {at}");
    }
}

/// A state of many keys and a graph, and one some keys of which changed since.
fn before_and_after() -> (ShardState, ShardState) {
    let mut state = ShardState::default();
    let write = (0_u32..8000).fold(WriteBatch::new(), |batch, key| {
        batch.put(key.to_be_bytes(), [5; 1024])
    });
    let _put = state.apply(Version::new(1), Command::Kv(write)).sure();
    let before = state.clone();
    let again = (0_u32..8000)
        .step_by(1000)
        .fold(WriteBatch::new(), |batch, key| {
            batch.put(key.to_be_bytes(), [6; 1024])
        });
    let _again = state.apply(Version::new(2), Command::Kv(again)).sure();
    let (_, _) = (vertex(&mut state, 3, 5), vertex(&mut state, 4, 9));
    (before, state)
}

/// The chunks of `state` between two marks, each with where it begins and
/// ends.
fn between(state: &ShardState, after: &Mark, until: Option<&Mark>) -> Vec<(Mark, Mark, Vec<u8>)> {
    let mut chunks = Vec::new();
    let mut after = after.clone();
    while let Some((chunk, end)) = state.chunk_in(Some(&after), until).unwrap() {
        assert!(end > after && until.is_none_or(|until| end <= *until));
        chunks.push((std::mem::replace(&mut after, end.clone()), end, chunk));
    }
    chunks
}

/// The spans of a state may go into another in any order, over what is there.
#[test]
fn a_state_comes_together_from_its_spans_over_another() {
    let (mut before, state) = before_and_after();
    let stray = WriteBatch::new()
        .put(700_u32.to_be_bytes().repeat(2), "stray")
        .put(9000_u32.to_be_bytes(), "past the last");
    let _strays = before.apply(Version::new(2), Command::Kv(stray)).sure();
    let worth = std::num::NonZeroU64::new(1 << 20).unwrap();
    let parts = state.parts(4, worth).unwrap();
    assert_eq!(parts.len(), 4);
    assert!(parts.is_sorted(), "{parts:?}");
    assert_eq!(parts.last(), Some(&Mark::Keys), "the pages apart");
    let sizes: Vec<_> = std::iter::once(&Mark::Head)
        .chain(&parts)
        .zip(&parts)
        .map(|(after, until)| {
            let chunks = between(&state, after, Some(until));
            chunks
                .iter()
                .map(|(_, _, chunk)| chunk.len())
                .sum::<usize>()
        })
        .collect();
    let [least, most] = [sizes.iter().min(), sizes.iter().max()].map(Option::unwrap);
    assert!(most - least < 1 << 16, "about as large: {sizes:?}");

    let mut taken = before.under(&state.head().unwrap()).unwrap();
    let starts: Vec<_> = std::iter::once(&Mark::Head).chain(&parts).collect();
    for (at, start) in starts.iter().enumerate().rev() {
        let until = parts.get(at);
        let mut reached = (*start).clone();
        for (after, end, chunk) in between(&state, start, until) {
            taken.put_chunk((&after, &end), &chunk).sure().unwrap();
            reached = end;
        }
        taken.clear(&reached, until).sure();
    }
    assert_eq!(taken, state);
}

#[test]
fn a_small_state_is_not_parted() {
    let mut state = ShardState::default();
    let _put = state.apply(Version::new(1), put("a")).sure();
    let least = std::num::NonZeroU64::new(1 << 20).unwrap();
    assert_eq!(state.parts(7, least).unwrap(), []);
    let _vertex = vertex(&mut state, 2, 5);
    assert_eq!(state.parts(7, least).unwrap(), [Mark::Keys]);
}

#[test]
fn a_chunk_that_ends_elsewhere_is_refused() {
    let (_, state) = before_and_after();
    let mut taken = ShardState::assemble([state.head().unwrap().as_slice()]).unwrap();
    let (chunk, _) = state.chunk_in(Some(&Mark::Head), None).unwrap().unwrap();
    let end = Mark::Key(b"elsewhere".to_vec());
    let refused = taken.put_chunk((&Mark::Head, &end), &chunk).sure();
    assert_eq!(refused, Err(DecodeError::Invalid));
}

#[test]
fn marks_keep_their_order_as_bytes() {
    let (_, state) = before_and_after();
    let mut marks: Vec<_> = state.chunks_after(None).map(|cut| cut.unwrap().1).collect();
    marks.extend([Mark::Keys, Mark::Key(Vec::new()), Mark::Key(vec![0xff; 40])]);
    marks.sort();
    let written: Vec<_> = marks.iter().map(Mark::to_bytes).collect();
    assert!(written.is_sorted_by(|one, next| one < next), "{written:?}");
    for (mark, bytes) in marks.iter().zip(&written) {
        assert_eq!(Mark::from_bytes(bytes).as_ref(), Ok(mark));
    }
    for strange in [&[][..], &[0, 1], &[2, 1], &[3, 1], &[4]] {
        assert!(Mark::from_bytes(strange).is_err(), "{strange:?}");
    }
}
