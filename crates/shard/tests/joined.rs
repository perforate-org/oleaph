//! Shards that splits made of one, joined again: what comes of it holds what
//! the shard would have held had it never split.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use blake3 as _;
use lara_graph::{Direction, EdgeLabel, NodeId};
use oleaph_codec as _;
use oleaph_graph::{Change, Ends, GlobalVertexId, Vgp};
use oleaph_shard::{
    Applied, Manifest, Missing, NamespaceId, Shard, ShardId, ShardState, Split, Unjoined, settle,
};
use oleaph_storage::group::Slot;
use oleaph_storage::{
    Command, Deadline, Decide, Decided, Decision, Draft, End, Hand, KvState, Lifetime, Memory,
    Outcome, Passage, Piece, Prepare, Primary, Span, Sure as _, TxnId, Version, WriteBatch,
};
use proptest::prelude::*;
use tempfile as _;
use thiserror as _;

const SPACE: NamespaceId = NamespaceId::DEFAULT;
const FOLLOWS: EdgeLabel = EdgeLabel::new(3);
const SLOTS: u16 = 6;

/// Key `rest` of slot `slot`.
fn key(slot: u16, rest: u8) -> Vec<u8> {
    [Slot::new(slot).unwrap().start().as_slice(), &[rest]].concat()
}

fn apply(state: &mut ShardState, now: u64, command: Command) -> Outcome {
    let next = Version::new(state.kv().version().get() + 1);
    let applied = state.apply_noting(next, Deadline::from_millis(now), command, |_| {});
    match applied.sure() {
        Applied::Data(outcome) => outcome,
        other @ (Applied::Split(_) | Applied::Misrouted(_) | Applied::Locked | _) => {
            panic!("{other:?}")
        }
    }
}

/// `state` split before `slot`: the new shard.
fn split(state: &mut ShardState, slot: u16, right: u64) -> ShardState {
    let at = Slot::new(slot).unwrap().start();
    let split = Split::new(at, ShardId::new(right), state.shard().epoch());
    let (_halves, born) = state.split(&split, Memory::default()).sure().unwrap();
    born
}

fn whole() -> ShardState {
    let mut state = ShardState::new(Shard::whole(SPACE, ShardId::new(1)), KvState::default());
    for slot in 0..SLOTS {
        let labels = Vec::new();
        let vgp = Vgp::new(slot);
        let _made = apply(
            &mut state,
            1,
            Command::Graph(Change::AddNode { vgp, labels }),
        );
    }
    state
}

/// The vertex of slot `slot`.
fn vertex(slot: u16) -> GlobalVertexId {
    GlobalVertexId::new(Vgp::new(slot), NodeId::new(0))
}

/// One change of what the shards hold.
#[derive(Debug, Clone)]
enum Step {
    Put(u16, u8, u8),
    Lasting(u16, u8, u64),
    Delete(u16, u8),
    Link(u16),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        (0..SLOTS, 0..4_u8, any::<u8>())
            .prop_map(|(slot, rest, value)| Step::Put(slot, rest, value)),
        (0..SLOTS, 0..4_u8, 1..200_u64)
            .prop_map(|(slot, rest, until)| Step::Lasting(slot, rest, until)),
        (0..SLOTS, 0..4_u8).prop_map(|(slot, rest)| Step::Delete(slot, rest)),
        (0..SLOTS).prop_map(Step::Link),
    ];
    prop::collection::vec(step, 0..40)
}

impl Step {
    const fn slot(&self) -> u16 {
        let (Self::Put(slot, ..)
        | Self::Lasting(slot, ..)
        | Self::Delete(slot, _)
        | Self::Link(slot)) = self;
        *slot
    }

    fn command(&self) -> Command {
        match *self {
            Self::Put(slot, rest, value) => {
                Command::Kv(WriteBatch::new().put(key(slot, rest), vec![value]))
            }
            Self::Lasting(slot, rest, until) => {
                let until = Lifetime::Until(Deadline::from_millis(until));
                Command::Kv(WriteBatch::new().put_for(key(slot, rest), b"brief", until))
            }
            Self::Delete(slot, rest) => Command::Kv(WriteBatch::new().delete(key(slot, rest))),
            Self::Link(slot) => {
                let ends = Ends::new(vertex(slot), FOLLOWS, vertex(slot));
                Command::Graph(Change::AddEdge(ends))
            }
        }
    }
}

/// A key and its value.
type Entry = (Vec<u8>, Vec<u8>);

/// What a read of all of `state` finds: its keys, and how many edges leave each
/// vertex.
fn all(state: &ShardState) -> (Vec<Entry>, Vec<usize>) {
    let entries = state.kv().iter().map(|entry| {
        let (key, value) = entry.sure();
        (key.into_owned(), value.into_owned())
    });
    let linked = (0..SLOTS).map(|slot| {
        let next = state
            .graph()
            .neighbors(vertex(slot), FOLLOWS, Direction::Outgoing);
        next.unwrap().len()
    });
    (entries.collect(), linked.collect())
}

/// What else `state` keeps than `other`, whether a read finds it or not,
/// besides decisions: a shard keeps those that joined it.
fn beyond(state: &ShardState, other: &ShardState) -> Vec<Missing> {
    let [own, others] = [state, other].map(|state| {
        let manifest = Manifest::of((state.kv(), state.graph()), &Span::FULL);
        manifest.sure().unwrap()
    });
    let mut missing = own.missing(&others);
    missing.retain(|one| !matches!(one, Missing::Whole(Piece::Decisions(_))));
    missing
}

proptest! {
    #[test]
    fn joined_shards_hold_what_one_would(
        steps in steps(),
        cuts in (1..3_u16, 3..SLOTS),
        first in 0..3_usize,
    ) {
        let mut one = whole();
        let mut low = whole();
        let mut middle = split(&mut low, cuts.0, 2);
        let high = split(&mut middle, cuts.1, 3);
        let mut parts = [low, middle, high];
        for (step, now) in steps.iter().zip(1..) {
            let part = usize::from(step.slot() >= cuts.0) + usize::from(step.slot() >= cuts.1);
            let done = apply(&mut parts[part], now, step.command());
            let alike = apply(&mut one, now, step.command());
            prop_assert_eq!(std::mem::discriminant(&done), std::mem::discriminant(&alike));
        }
        // The keys need not come in order.
        parts.rotate_left(first);
        let [mut joined, second, third] = parts;
        joined.join(&second).unwrap();
        joined.join(&third).unwrap();
        prop_assert!(joined.shard().is_whole());
        prop_assert_eq!(joined.kv().now(), one.kv().now());
        prop_assert_eq!(all(&joined), all(&one));
        prop_assert_eq!(beyond(&joined, &one), []);
        prop_assert_eq!(beyond(&one, &joined), []);
        prop_assert_eq!(joined.kv().moving().arrival(), None);
        // It goes on as any shard does.
        let _put = apply(&mut joined, 300, Command::Kv(WriteBatch::new().put(key(1, 1), "x")));
        let put = joined.kv().get(&key(1, 1)).sure();
        prop_assert_eq!(put.as_deref(), Some(&b"x"[..]));
    }
}

#[test]
fn shards_that_are_not_parts_of_one_are_not_joined() {
    let mut low = whole();
    let mut high = split(&mut low, 3, 2);
    let astray = |joined| matches!(joined, Err(Unjoined::Astray));
    assert!(astray(low.clone().join(&low)), "the same keys");
    let elsewhere = ShardState::new(
        Shard::whole(NamespaceId::new(9), ShardId::new(5)),
        KvState::default(),
    );
    assert!(astray(low.join(&elsewhere)), "of another namespace");
    let mut other = ShardState::new(
        Shard::whole(NamespaceId::new(9), ShardId::new(5)),
        KvState::default(),
    );
    let far = split(&mut other, 3, 6);
    assert!(
        astray(low.join(&far)),
        "keys apart, but of another namespace"
    );

    let prepared = prepare(&mut high, 1, key(4, 0));
    assert!(matches!(prepared, Outcome::Prepared(_)), "{prepared:?}");
    assert!(matches!(low.clone().join(&high), Err(Unjoined::Locked)));
    assert!(matches!(high.clone().join(&low), Err(Unjoined::Locked)));
    high.abandon().sure();
    assert!(!low.shard().is_whole(), "half of its namespace");
    low.join(&high).unwrap();
    assert!(low.shard().is_whole());
}

/// Prepares on `state` the transaction `id`, which writes `at`.
fn prepare(state: &mut ShardState, id: u128, at: Vec<u8>) -> Outcome {
    let mut draft = Draft::new(state.kv().version());
    draft.put(at, "t");
    let part = draft.into_part(SPACE);
    let primary = Primary::new(SPACE, key(0, 0));
    let prepare =
        Prepare::alone(TxnId::new(id), primary, Deadline::from_millis(100), part).unwrap();
    apply(state, 1, Command::Prepare(prepare))
}

#[test]
fn a_transaction_ends_on_each_shard_as_on_any() {
    let mut low = whole();
    let mut high = split(&mut low, 3, 2);
    let far = Deadline::from_millis(5_000);
    for id in 1..=3 {
        for (state, slot) in [(&mut low, 1), (&mut high, 4)] {
            let _prepared = prepare(state, id, key(slot, u8::try_from(id).unwrap()));
        }
    }
    let decide = |id, decision| {
        let primary = Primary::new(SPACE, key(0, 0));
        Command::Decide(Decide::new(
            TxnId::new(id),
            primary,
            Deadline::from_millis(100),
            decision,
        ))
    };
    let _first = apply(&mut low, 5_000, decide(1, Decision::Committed(far)));
    let _second = apply(&mut high, 2, decide(2, Decision::Abort));
    settle(&mut [&mut low, &mut high]).sure();
    let told = high.kv().decided(TxnId::new(1));
    assert!(matches!(told, Some(Decided::Committed(at)) if at.moment() == far));
    assert_eq!(high.kv().now(), far, "the clock goes along");
    assert_eq!(high.kv().get(&key(4, 1)).sure().as_deref(), Some(&b"t"[..]));
    assert_eq!(low.kv().decided(TxnId::new(2)), Some(Decided::Aborted));
    assert_eq!(low.kv().get(&key(1, 2)).sure(), None);
    for state in [&mut low, &mut high] {
        let left: Vec<TxnId> = state.kv().pending().map(Prepare::id).collect();
        assert_eq!(left, [TxnId::new(3)], "nobody decided it");
        state.abandon().sure();
        assert_eq!(state.kv().pending().count(), 0);
        assert_eq!(state.kv().decided(TxnId::new(3)), Some(Decided::Aborted));
    }
    low.join(&high).unwrap();
    assert_eq!(low.kv().get(&key(4, 1)).sure().as_deref(), Some(&b"t"[..]));
    assert_eq!(low.kv().now(), far);
}

#[test]
fn a_shard_in_the_middle_of_a_handover_is_joined() {
    let (mut low, mut one) = (whole(), whole());
    let mut high = split(&mut low, 3, 2);
    for state in [&mut low, &mut one] {
        let _put = apply(state, 1, Command::Kv(WriteBatch::new().put(key(2, 1), "a")));
    }
    let [start, end] = [2, 3].map(|slot| Slot::new(slot).unwrap().start().to_vec());
    let span = Span::new(start, End::Before(end)).unwrap();
    let passage = Passage::new(
        TxnId::new(7),
        Primary::new(SPACE, key(0, 0)),
        Deadline::from_millis(100),
        span,
    );
    let _still = apply(&mut low, 1, Command::Hand(Hand::Still(passage.clone())));
    let _open = apply(&mut high, 1, Command::Hand(Hand::Open(passage)));
    assert_eq!(low.kv().moving().withdrawals().count(), 1);
    for state in [&mut low, &mut high] {
        state.abandon().sure();
        assert_eq!(state.kv().moving().withdrawals().count(), 0);
        assert_eq!(state.kv().moving().arrival(), None);
    }
    high.join(&low).unwrap();
    assert_eq!(all(&high), all(&one));
}
