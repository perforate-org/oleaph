//! A span of keys, with its partitions of the graph, handed from one shard
//! to another while both are written: whatever order things come in, one
//! shard at most holds it, with what its writers left there.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use std::collections::BTreeMap;

use blake3 as _;
use lara_graph::{Direction, EdgeLabel, NodeId};
use oleaph_codec::Reader;
use oleaph_graph::{
    Answer, Applied as GraphApplied, Change, EdgeIntent, EdgeIntents, Ends, GlobalVertexId,
    GraphRead, Neighbors, Tract, Vgp,
};
use oleaph_levels::Level;
use oleaph_shard::{
    Admission, Applied, Cutting, Manifest, Missing, Reading, Shard, ShardId, ShardState, SpaceId,
    Split,
};
use oleaph_storage::group::beside;
use oleaph_storage::{
    Abort, Collect, Command, Contents, Deadline, Decide, Decided, Decision, Draft, End, Hand,
    Handing, KvState, Memory, Moments, Noted, Outcome, Outline, Part, Passage, Piece, Prepare,
    Primary, Span, Sure, TxnId, Unhanded, Unreadable, Version, Way, WriteBatch,
};
use proptest::prelude::*;
use tempfile as _;
use thiserror as _;

const SPACE: SpaceId = SpaceId::DEFAULT;
const FOLLOWS: EdgeLabel = EdgeLabel::new(3);
/// The deadline of every handover.
const EXPIRES: Deadline = Deadline::from_millis(1_000);
/// One before any other transaction expires.
const NEVER: Deadline = Deadline::from_millis(1_000_000);

/// Key `rest` of slot `slot`.
fn key(slot: u32, rest: &[u8]) -> Vec<u8> {
    [beside(Vgp::new(slot)).as_slice(), rest].concat()
}

/// The slots 2 and 3, of the giver's.
fn span() -> Span {
    Span::new(key(2, &[]), End::Before(key(4, &[]))).unwrap()
}

/// The first handover back, from the taker to the giver.
const BACK: u128 = 100;

/// Where the handover `id` is decided: a key its giver keeps.
fn passage(id: u128) -> Passage {
    let slot = if id < BACK { 1 } else { 9000 };
    let primary = Primary::new(SPACE, key(slot, b"decided here"));
    Passage::new(TxnId::new(id), primary, EXPIRES, span())
}

/// A shard and the clock its commands are stamped with.
struct Side {
    state: ShardState,
    clock: u64,
}

impl Side {
    /// Applies `command`: `None` when the shard holds not all it touches.
    /// The state cut into chunks and put together is the same after each.
    fn try_apply(&mut self, command: Command) -> Option<Outcome> {
        let encoded = command.encode().unwrap();
        let logged = Command::decode(Level::FIRST, encoded.payload()).unwrap();
        assert_eq!(&logged, encoded.command(), "as the log has it");
        let version = Version::new(self.state.kv().version().get() + 1);
        let moment = Deadline::from_millis(self.clock);
        let applied = self.state.apply_noting(version, moment, logged, |_| {});
        let chunks: Vec<Vec<u8>> = self
            .state
            .chunks_after(None)
            .map(|chunk| chunk.unwrap().0)
            .collect();
        let copy = ShardState::assemble(chunks.iter().map(Vec::as_slice));
        assert!(copy.unwrap() == self.state, "a snapshot holds it all");
        match applied.sure() {
            Applied::Data(outcome) => Some(outcome),
            Applied::Misrouted(_) => None,
            other @ (Applied::Split(_) | Applied::Locked | _) => panic!("{other:?}"),
        }
    }

    fn apply(&mut self, command: Command) -> Outcome {
        self.try_apply(command).unwrap()
    }

    fn put(&mut self, key: Vec<u8>, value: &str) -> Option<Outcome> {
        self.try_apply(Command::Kv(WriteBatch::new().put(key, value)))
    }

    fn vertex(&mut self, vgp: u32) -> GlobalVertexId {
        let change = Change::AddNode {
            vgp: Vgp::new(vgp),
            labels: Vec::new(),
        };
        let outcome = self.apply(Command::Graph(change));
        let Outcome::Graphed {
            answer: Answer::Applied(GraphApplied::Added(vertex)),
            ..
        } = outcome
        else {
            panic!("{outcome:?}");
        };
        vertex
    }

    fn follows(&self, vertex: GlobalVertexId) -> usize {
        let graph = self.state.graph();
        let next = graph.neighbors(vertex, FOLLOWS, Direction::Outgoing);
        next.unwrap().len()
    }

    /// Has the partitions of the span in a graph of their own, for the
    /// handover `id`, until they are.
    fn apart(&mut self, id: u128) {
        loop {
            let apart = self.apply(Command::Hand(Hand::Apart(passage(id))));
            assert!(matches!(apart, Outcome::Committed(_)), "{apart:?}");
            let manifest = Manifest::of((self.state.kv(), self.state.graph()), &span());
            if manifest.sure().unwrap().is_some() {
                break;
            }
        }
    }

    fn manifest(&self) -> Manifest {
        let manifest = Manifest::of((self.state.kv(), self.state.graph()), &span());
        let manifest = manifest.sure().unwrap().unwrap();
        let mut encoded = Vec::new();
        manifest.encode(&mut encoded).unwrap();
        let mut reader = Reader::new(&encoded);
        let decoded = Manifest::decode(&mut reader);
        assert_eq!(decoded, Ok(manifest.clone()), "as a carrier reads it");
        assert!(reader.finish().is_ok(), "all of it");
        manifest
    }

    /// Its part of the handover `id` of `contents`, either way.
    fn prepare(&mut self, id: u128, way: Way, contents: Contents) -> Outcome {
        let prepare = prepare(id, way, contents);
        self.apply(Command::Prepare(prepare))
    }

    fn decide(&mut self, id: u128, decision: Decision) -> Outcome {
        let passage = passage(id);
        let decide = Decide::new(passage.id(), passage.primary().clone(), EXPIRES, decision);
        self.apply(Command::Decide(decide))
    }

    fn holds(&self) -> bool {
        self.state.shard().keys().contains(span().start())
    }

    /// The values of the span, as reads of the newest version see them.
    fn values(&self) -> BTreeMap<Vec<u8>, Vec<u8>> {
        let entries = self.state.kv().iter().map(Sure::sure);
        entries
            .filter(|(key, _)| span().contains(key))
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }
}

fn part(way: Way, contents: Contents) -> Part {
    let nothing = Draft::new(Version::ZERO).into_part(SPACE);
    nothing.handing(Handing::new(way, span(), contents))
}

/// The part of the handover `id` on one of its two shards.
fn prepare(id: u128, way: Way, contents: Contents) -> Prepare {
    let parts = [Way::Give, Way::Take].map(|each| part(each, contents).digest().unwrap());
    let passage = passage(id);
    Prepare::new(
        passage.id(),
        passage.primary().clone(),
        EXPIRES,
        Outline::of(parts).unwrap(),
        part(way, contents),
    )
}

/// The giver holds slots 0 to 8191, and the taker the others.
fn shards() -> (Side, Side) {
    let mut state = ShardState::new(Shard::whole(SPACE, ShardId::new(1)), KvState::default());
    let first = WriteBatch::new()
        .put(key(1, b"stays"), "1")
        .put(key(9000, b"own"), "9");
    let _made: Applied = state.apply(Version::new(1), Command::Kv(first)).sure();
    let split = Split::new(key(8192, &[]), ShardId::new(2), state.shard().epoch());
    let (_halves, right) = state.split(&split, Memory::default()).sure().unwrap();
    let side = |half| Side {
        state: half,
        clock: 1,
    };
    (side(state), side(right))
}

/// The piece `missing` stands for, as `state` holds it.
fn cut(missing: Missing, state: &ShardState) -> Piece {
    match missing {
        Missing::Whole(piece) => piece,
        Missing::Cut(cutting) => {
            let mut encoded = Vec::new();
            cutting.encode(&mut encoded).unwrap();
            let mut reader = Reader::new(&encoded);
            assert_eq!(Cutting::decode(&mut reader), Ok(cutting.clone()), "sent");
            cutting.read((state.kv(), state.graph())).sure().unwrap()
        }
    }
}

/// Sends `taker` what it misses of the span: how many pieces.
fn stage(giver: &Side, taker: &mut Side, id: u128) -> usize {
    let missing = giver.manifest().missing(&taker.manifest());
    let count = missing.len();
    for one in missing {
        let piece = cut(one, &giver.state);
        let staged = taker.apply(Command::Hand(Hand::Stage(TxnId::new(id), piece)));
        assert!(matches!(staged, Outcome::Committed(_)), "{staged:?}");
    }
    count
}

/// The moment a part was prepared at.
fn prepared(outcome: &Outcome) -> Deadline {
    let Outcome::Prepared { moments, .. } = outcome else {
        panic!("{outcome:?}");
    };
    moments.first().before()
}

fn hand_over(giver: &mut Side, taker: &mut Side, id: u128) {
    let _open = taker.apply(Command::Hand(Hand::Open(passage(id))));
    giver.apart(id);
    let _pieces = stage(giver, taker, id);
    let contents = giver.manifest().contents();
    let gave = prepared(&giver.prepare(id, Way::Give, contents));
    let took = prepared(&taker.prepare(id, Way::Take, contents));
    let past = Decision::Commit(Moments::since(gave.max(took).next()));
    let Outcome::Decided(at) = giver.decide(id, past) else {
        panic!("the giver commits");
    };
    let settled = taker.decide(id, Decision::Committed(at.moment()));
    assert!(matches!(settled, Outcome::Decided(_)), "{settled:?}");
}

#[test]
fn a_span_and_its_partitions_change_hands() {
    let (mut giver, mut taker) = shards();
    for index in 0..3_000_u16 {
        let slot = 2 + index % 2;
        let _put = giver.state.apply(
            Version::new(giver.state.kv().version().get() + 1),
            Command::Kv(
                WriteBatch::new().put(key(slot.into(), &index.to_be_bytes()), vec![7; 2_000]),
            ),
        );
    }
    let (here, there) = (giver.vertex(2), giver.vertex(1));
    let _linked = giver.apply(Command::Graph(Change::AddEdge(Ends::new(
        here, FOLLOWS, there,
    ))));
    let opened = taker.apply(Command::Hand(Hand::Open(passage(1))));
    assert!(matches!(opened, Outcome::Committed(_)), "{opened:?}");
    let whole = Manifest::of((giver.state.kv(), giver.state.graph()), &span());
    assert_eq!(whole.sure().unwrap(), None, "in a graph with others");
    giver.apart(1);
    let first = stage(&giver, &mut taker, 1);
    assert!(first > 2, "{first} pieces");
    assert_eq!(taker.state.kv().moving().arrival(), Some(&passage(1)));
    assert!(!taker.holds(), "staged alone");

    // Written while it is staged, and then held still.
    let _late = giver.put(key(3, b"late"), "x").unwrap();
    let held = giver.apply(Command::Hand(Hand::Still(passage(1))));
    assert!(matches!(held, Outcome::Committed(_)), "{held:?}");
    let refused = giver.put(key(3, b"later"), "x").unwrap();
    let Outcome::Aborted(Abort::Held { by, deadline, .. }) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!((by, deadline), (TxnId::new(1), EXPIRES));
    let batch = WriteBatch::new().put(key(3, b"later"), "x");
    // Nor on the fast path.
    assert_eq!(giver.state.admits(&batch), Admission::Locked);
    let grown = giver.apply(Command::Graph(Change::AddNode {
        vgp: Vgp::new(3),
        labels: Vec::new(),
    }));
    assert!(
        matches!(grown, Outcome::Aborted(Abort::Held { .. })),
        "{grown:?}"
    );
    let beside = giver.put(key(1, b"beside"), "x").unwrap();
    assert!(matches!(beside, Outcome::Committed(_)), "outside the span");

    let contents = giver.manifest().contents();
    let early = taker.prepare(1, Way::Take, contents);
    assert_eq!(
        early,
        Outcome::Aborted(Unhanded::Unlike.into()),
        "missing one"
    );
    let again = stage(&giver, &mut taker, 1);
    assert!(again < first, "{again} of {first} pieces again");
    let took = prepared(&taker.prepare(1, Way::Take, contents));
    let gave = prepared(&giver.prepare(1, Way::Give, contents));
    assert_eq!(giver.values().len(), 3_001, "read until it is given");
    let moments = Moments::past(gave.max(took));
    let Outcome::Decided(at) = giver.decide(1, Decision::Commit(moments)) else {
        panic!("the giver commits");
    };
    assert!(!giver.holds() && !taker.holds(), "between the two");
    assert_eq!(giver.put(key(3, b"later"), "x"), None, "misrouted");
    let _taken = taker.decide(1, Decision::Committed(at.moment()));
    assert!(taker.holds());
    assert_eq!(taker.values().len(), 3_001);
    assert_eq!(taker.follows(here), 1, "the partition came along");
    let graphs = [&taker, &giver].map(|side| side.state.graph().held().collect::<Vec<_>>());
    let tract = |from, to| Tract::new(Vgp::new(from), Vgp::new(to)).unwrap();
    assert_eq!(graphs, [[tract(2, 3)], [tract(0, 1)]]);
    let _after = taker.put(key(3, b"later"), "x").unwrap();
    assert!(taker.state.kv().moving().arrival().is_none());

    // Nothing reads there as of before it came, and all of it after.
    let came = taker.state.kv().version();
    assert!(matches!(
        taker.state.kv().view(Version::new(came.get() - 2)),
        Err(Unreadable::Forgotten { .. })
    ));
    assert!(taker.state.kv().view(Version::new(came.get() - 1)).is_ok());
    let followed = GraphRead::Neighbors(Neighbors::new(here, FOLLOWS, Direction::Outgoing));
    let reading = Reading::from(&taker.state);
    assert_eq!(
        reading.graph_as_of(at.moment(), &followed),
        Err(oleaph_storage::Unsettled::Open {
            closed: at.moment().before()
        })
    );

    // What the giver keeps of it is swept, a little at a time.
    assert!(giver.state.kv().moving().is_littered());
    let mut sweeps = 0;
    while giver.state.kv().moving().is_littered() {
        let _swept = giver.apply(Command::Hand(Hand::Sweep));
        sweeps += 1;
        assert!(sweeps < 100, "a sweep clears some");
    }
    assert!(sweeps > 1, "{sweeps} sweeps");
    assert_eq!(giver.values().len(), 0);
    assert_eq!(
        giver.state.kv().get(&key(1, b"stays")).sure().unwrap(),
        b"1".as_slice()
    );
}

#[test]
fn what_its_carrier_left_is_swept_past_its_deadline() {
    let (mut giver, mut taker) = shards();
    let _put = giver.put(key(2, b"a"), "1");
    let _vertex = giver.vertex(3);
    let _open = taker.apply(Command::Hand(Hand::Open(passage(1))));
    giver.apart(1);
    let _pieces = stage(&giver, &mut taker, 1);
    let staged = taker.manifest();
    taker.clock = EXPIRES.millis();
    let _tick = taker.apply(Command::Tick);
    assert!(!taker.state.kv().moving().is_littered(), "in time");
    let _early = taker.apply(Command::Hand(Hand::Sweep));
    assert_eq!(taker.manifest(), staged, "nothing was swept");
    taker.clock += 1;
    let _later = taker.apply(Command::Tick);
    assert!(taker.state.kv().moving().is_littered(), "left");
    let _swept = taker.apply(Command::Hand(Hand::Sweep));
    assert!(!taker.state.kv().moving().is_littered(), "swept");
    assert!(taker.state.kv().moving().arrival().is_none());
    assert_eq!(taker.values().len(), 0);
    assert_eq!(taker.state.graph().footprints().count(), 0, "nor pages");
    let took = taker.prepare(1, Way::Take, giver.manifest().contents());
    assert!(
        matches!(took, Outcome::Aborted(Abort::Unhanded(_))),
        "not taken any more: {took:?}"
    );
}

#[test]
fn a_span_that_changes_hands_is_told_of() {
    let (mut giver, mut taker) = shards();
    let _open = taker.apply(Command::Hand(Hand::Open(passage(1))));
    let _pieces = stage(&giver, &mut taker, 1);
    let contents = giver.manifest().contents();
    let took = prepared(&taker.prepare(1, Way::Take, contents));
    let gave = prepared(&giver.prepare(1, Way::Give, contents));
    let at = gave.max(took).next();
    for (side, decision) in [
        (&mut giver, Decision::Commit(Moments::since(at))),
        (&mut taker, Decision::Committed(at)),
    ] {
        let passage = passage(1);
        let decide = Decide::new(passage.id(), passage.primary().clone(), EXPIRES, decision);
        let version = Version::new(side.state.kv().version().get() + 1);
        let mut handed = Vec::new();
        let applied = side.state.apply_noting(
            version,
            Deadline::from_millis(side.clock),
            Command::Decide(decide),
            |noted| {
                if let Noted::Handed(span) = noted {
                    handed.push(span.clone());
                }
            },
        );
        assert!(matches!(applied.sure(), Applied::Data(Outcome::Decided(_))));
        assert_eq!(handed, [span()], "once, on either side");
    }
}

#[test]
fn a_handover_aborted_leaves_the_span_where_it_was() {
    let (mut giver, mut taker) = shards();
    let _put = giver.put(key(2, b"a"), "1");
    let vertex = giver.vertex(3);
    let _open = taker.apply(Command::Hand(Hand::Open(passage(1))));
    giver.apart(1);
    let _pieces = stage(&giver, &mut taker, 1);
    let contents = giver.manifest().contents();
    let _took = prepared(&taker.prepare(1, Way::Take, contents));
    let _gave = prepared(&giver.prepare(1, Way::Give, contents));
    // Another handover waits for the one prepared, whatever its deadline.
    taker.clock = 5_000;
    let other = taker.apply(Command::Hand(Hand::Open(passage(2))));
    assert!(
        matches!(other, Outcome::Aborted(Abort::Held { .. })),
        "{other:?}"
    );
    let rolled = Outcome::Aborted(Abort::RolledBack(TxnId::new(1)));
    assert_eq!(giver.decide(1, Decision::Abort), rolled);
    assert_eq!(taker.decide(1, Decision::Abort), rolled);
    assert_eq!(
        taker.state.graph().footprints().count(),
        0,
        "its pages are gone"
    );
    assert!(taker.state.kv().moving().is_littered(), "its keys go next");
    let _swept = taker.apply(Command::Hand(Hand::Sweep));
    assert!(!taker.state.kv().moving().is_littered());
    let _again = giver.put(key(2, b"a"), "2").unwrap();
    assert_eq!(giver.follows(vertex), 0);
    let still = giver.apply(Command::Hand(Hand::Still(passage(1))));
    assert_eq!(still, rolled, "nor is it held still any more");
    assert_eq!(taker.apply(Command::Hand(Hand::Open(passage(1)))), rolled);

    // And the same span goes once more, over what is left of it.
    (giver.clock, taker.clock) = (1, 1);
    hand_over(&mut giver, &mut taker, 2);
    assert_eq!(
        taker.values(),
        BTreeMap::from([(key(2, b"a"), b"2".to_vec())])
    );
    assert_eq!(taker.follows(vertex), 0);
    // And back, and there again: from shards that both took it before.
    hand_over(&mut taker, &mut giver, BACK);
    assert!(giver.holds() && !taker.holds(), "back");
    let _once_more = giver.put(key(2, b"a"), "3").unwrap();
    hand_over(&mut giver, &mut taker, 3);
    assert_eq!(
        taker.values(),
        BTreeMap::from([(key(2, b"a"), b"3".to_vec())])
    );
}

#[test]
fn a_shard_takes_only_steps_of_the_handover_it_expects() {
    let (mut giver, mut taker) = shards();
    let _put = giver.put(key(2, b"a"), "1");
    let _vertex = giver.vertex(2);
    let unexpected = Outcome::Aborted(Unhanded::Unexpected.into());
    giver.apart(1);
    let pieces = giver.manifest().missing(&taker.manifest());
    let pieces: Vec<Piece> = pieces
        .into_iter()
        .map(|one| cut(one, &giver.state))
        .collect();
    assert_eq!(pieces.len(), 2, "keys and pages");
    for piece in &pieces {
        let stage = Command::Hand(Hand::Stage(TxnId::new(1), piece.clone()));
        assert_eq!(taker.apply(stage), unexpected, "none is open");
    }
    assert_eq!(
        taker.try_apply(Command::Hand(Hand::Still(passage(1)))),
        None,
        "held still where it is not"
    );
    assert_eq!(
        giver.try_apply(Command::Hand(Hand::Open(passage(1)))),
        None,
        "opened where it is"
    );
    let _open = taker.apply(Command::Hand(Hand::Open(passage(1))));
    let astray = Piece::Keys {
        span: Span::new(key(3, &[]), End::Before(key(5, &[]))).unwrap(),
        parcel: None,
    };
    for (id, piece) in [(2, pieces[0].clone()), (1, astray)] {
        let stage = Command::Hand(Hand::Stage(TxnId::new(id), piece));
        assert_eq!(
            taker.apply(stage),
            unexpected,
            "of another handover or span"
        );
    }
    let contents = giver.manifest().contents();
    let other = taker.prepare(2, Way::Take, contents);
    assert_eq!(other, Outcome::Aborted(Unhanded::Unlike.into()));
    let split = Split::new(key(9000, &[]), ShardId::new(3), taker.state.shard().epoch());
    assert!(
        taker.state.split(&split, Memory::default()).sure().is_err(),
        "no split while one is on its way"
    );
    // A handover whose deadline passed gives way.
    taker.clock = 5_000;
    let next = taker.apply(Command::Hand(Hand::Open(passage(2))));
    assert!(matches!(next, Outcome::Committed(_)), "{next:?}");
}

#[test]
fn a_part_that_hands_keys_over_does_nothing_else() {
    let (mut giver, mut taker) = shards();
    let contents = giver.manifest().contents();
    let by = |id: u128, primary: Primary, part: Part| {
        let outline = Outline::of([part.digest().unwrap()]).unwrap();
        let prepare = Prepare::new(TxnId::new(id), primary, EXPIRES, outline, part);
        Command::Prepare(prepare)
    };
    let kept = || passage(1).primary().clone();
    let of = |draft: Draft| {
        let handing = Handing::new(Way::Give, span(), contents);
        draft.into_part(SPACE).handing(handing)
    };
    let version = giver.state.kv().version();
    let mut reads = Draft::new(version);
    let _read = reads.get(giver.state.kv(), &key(1, b"stays"));
    let mut writes = Draft::new(version);
    writes.put(key(1, b"new"), "1");
    let (from, to) = (giver.vertex(1), giver.vertex(1));
    let edges = EdgeIntents::from(EdgeIntent::link(Ends::new(from, FOLLOWS, to)));
    let nothing = || of(Draft::new(version));
    let there = Primary::new(SPACE, key(2, b"p"));
    let mixed = giver.apply(by(7, kept(), nothing()));
    let unlike = Outcome::Aborted(Unhanded::Unlike.into());
    assert_eq!(mixed, unlike, "in a graph with partitions that stay");
    giver.apart(1);
    for (what, command) in [
        ("it reads", by(1, kept(), of(reads))),
        ("it writes", by(2, kept(), of(writes))),
        ("it links", by(3, kept(), nothing().changing(edges))),
        ("it is decided in what goes", by(4, there, nothing())),
    ] {
        let refused = giver.apply(command);
        assert_eq!(refused, Outcome::Aborted(Unhanded::Unfit.into()), "{what}");
    }
    let _alone = prepared(&giver.apply(by(5, kept(), nothing())));
    // The taker holds as little there as the giver, but expects nothing.
    let unopened = taker.prepare(6, Way::Take, contents);
    assert_eq!(unopened, Outcome::Aborted(Unhanded::Unexpected.into()));
}

#[test]
fn a_transaction_decided_in_the_span_is_asked_of_its_taker() {
    let (mut giver, mut taker) = shards();
    let primary = Primary::new(SPACE, key(2, b"p"));
    let txn = |id, at: Vec<u8>, edges| {
        let mut draft = Draft::new(Version::new(1));
        draft.put(at, "t");
        Prepare::alone(
            TxnId::new(id),
            primary.clone(),
            NEVER,
            draft.into_part(SPACE).changing(edges),
        )
        .unwrap()
    };
    let decide = |id, decision| {
        Command::Decide(Decide::new(
            TxnId::new(id),
            primary.clone(),
            NEVER,
            decision,
        ))
    };
    let of = Vgp::new(9000);
    let adding = EdgeIntents::NONE.adding(GlobalVertexId::new(of, NodeId::new(0)));
    let nodes = |side: &Side| {
        let graph = side.state.graph().graph(of).unwrap();
        (graph.node_count(), graph.live_node_count())
    };
    let none = EdgeIntents::NONE;
    let _ready = prepared(&giver.apply(Command::Prepare(txn(7, key(2, b"p"), none.clone()))));
    let _there = prepared(&taker.apply(Command::Prepare(txn(7, key(9000, b"q"), none))));
    let _late = prepared(&taker.apply(Command::Prepare(txn(8, key(9000, b"r"), adding))));
    assert_eq!(
        nodes(&taker),
        (2, 2),
        "kept, beside what names the partition"
    );
    let _open = taker.apply(Command::Hand(Hand::Open(passage(1))));
    let before = giver.manifest().contents();
    let locked = giver.prepare(1, Way::Give, before);
    assert!(matches!(locked, Outcome::Aborted(Abort::Held { by, .. }) if by == TxnId::new(7)));
    let Outcome::Decided(at) = giver.apply(decide(
        7,
        Decision::Commit(Moments::since(Deadline::from_millis(3))),
    )) else {
        panic!("7 commits");
    };
    let _dropped = giver.apply(decide(8, Decision::Abort));
    let _pieces = stage(&giver, &mut taker, 1);
    let contents = giver.manifest().contents();
    let gave = prepared(&giver.prepare(1, Way::Give, contents));
    // Nothing is decided in the span until the handover is.
    let ninth = giver.apply(decide(9, Decision::Abort));
    assert!(
        matches!(ninth, Outcome::Aborted(Abort::Held { .. })),
        "{ninth:?}"
    );
    // The taker has part of 7, and is told how it came out first.
    let waits = taker.prepare(1, Way::Take, contents);
    assert!(matches!(waits, Outcome::Aborted(Abort::Held { by, .. }) if by == TxnId::new(7)));
    let _told = taker.apply(decide(7, Decision::Committed(at.moment())));
    let took = prepared(&taker.prepare(1, Way::Take, contents));
    let Outcome::Decided(handed) =
        giver.decide(1, Decision::Commit(Moments::since(gave.max(took).next())))
    else {
        panic!("the giver commits");
    };
    assert_eq!(giver.state.kv().decided(TxnId::new(7)), None);
    let _taken = taker.decide(1, Decision::Committed(handed.moment()));
    let decided = |id| taker.state.kv().decided(TxnId::new(id));
    assert!(matches!(decided(7), Some(Decided::Committed(_))));
    assert_eq!(decided(8), Some(Decided::Aborted));
    assert!(!taker.state.kv().is_locked(), "the part of 8 is dropped");
    assert_eq!(nodes(&taker), (2, 1), "and the number it kept given up");
    let told = taker.apply(decide(
        8,
        Decision::Commit(Moments::since(Deadline::from_millis(3))),
    ));
    assert_eq!(told, Outcome::Aborted(Abort::RolledBack(TxnId::new(8))));
}

#[test]
fn a_span_held_still_takes_no_part_and_lapses_behind_the_fence() {
    let (mut giver, mut taker) = shards();
    let (from, to) = (giver.vertex(2), giver.vertex(1));
    let _still = giver.apply(Command::Hand(Hand::Still(passage(1))));
    let other = giver.apply(Command::Hand(Hand::Still(passage(2))));
    assert!(
        matches!(other, Outcome::Aborted(Abort::Held { .. })),
        "{other:?}"
    );
    let elsewhere = || Primary::new(SPACE, key(1, b"p"));
    let alone = |id, primary, part| {
        Command::Prepare(Prepare::alone(TxnId::new(id), primary, NEVER, part).unwrap())
    };
    let part = || Draft::new(Version::ZERO).into_part(SPACE);
    let mut reads = Draft::new(giver.state.kv().version());
    let _read = reads.get(giver.state.kv(), &key(2, b"a"));
    let edges = EdgeIntents::from(EdgeIntent::link(Ends::new(from, FOLLOWS, to)));
    for (what, command) in [
        ("a read", alone(3, elsewhere(), reads.into_part(SPACE))),
        ("an edge", alone(4, elsewhere(), part().changing(edges))),
        (
            "a decision",
            alone(5, Primary::new(SPACE, key(2, b"p")), part()),
        ),
    ] {
        let refused = giver.apply(command);
        assert!(
            matches!(refused, Outcome::Aborted(Abort::Held { by, .. }) if by == TxnId::new(1)),
            "{what} there: {refused:?}"
        );
    }
    let _free = prepared(&giver.apply(alone(6, elsewhere(), part())));
    let fence = Command::Collect(Collect::Fence(EXPIRES.next()));
    let _fenced = giver.apply(fence.clone());
    let written = giver.put(key(2, b"a"), "1").unwrap();
    assert!(matches!(written, Outcome::Committed(_)), "{written:?}");
    drop(taker.apply(fence));
    for late in [
        taker.apply(Command::Hand(Hand::Open(passage(1)))),
        giver.apply(Command::Hand(Hand::Still(passage(1)))),
    ] {
        assert_eq!(late, Outcome::Aborted(Abort::Fenced(TxnId::new(1))));
    }
}

#[derive(Debug, Clone)]
enum Step {
    Put(u8),
    Delete(u8),
    Open,
    Stage,
    Still,
    Give,
    Take,
    Commit,
    Abort,
    Settle,
    Sweep,
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        6 => (0..6_u8).prop_map(Step::Put),
        2 => (0..6_u8).prop_map(Step::Delete),
        2 => Just(Step::Open),
        4 => Just(Step::Stage),
        1 => Just(Step::Still),
        3 => Just(Step::Give),
        3 => Just(Step::Take),
        3 => Just(Step::Commit),
        1 => Just(Step::Abort),
        3 => Just(Step::Settle),
        1 => Just(Step::Sweep),
    ];
    proptest::collection::vec(step, 0..120)
}

/// Writes `command` at whichever shard holds the span: whether it applied.
fn written(giver: &mut Side, taker: &mut Side, writes: WriteBatch) -> bool {
    let holder = if giver.holds() {
        giver
    } else if taker.holds() {
        taker
    } else {
        return false;
    };
    let outcome = holder.apply(Command::Kv(writes));
    let applied = matches!(outcome, Outcome::Committed(_));
    let held = matches!(outcome, Outcome::Aborted(Abort::Held { .. }));
    assert!(applied || held, "{outcome:?}");
    applied
}

proptest! {
    /// Whatever the carrier and the writers do in whatever order, the span
    /// is with one shard at most, just as written; and once the handover is
    /// decided, both shards know it alike.
    #[test]
    fn a_span_is_held_once_as_it_was_written(steps in steps()) {
        let (mut giver, mut taker) = shards();
        let mut model: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
        let mut decided: Option<Decision> = None;
        for (index, step) in steps.into_iter().enumerate() {
            let named = |number: u8| key(2 + u32::from(number % 2), &[number]);
            match step {
                Step::Put(number) => {
                    let value = index.to_string();
                    let writes = WriteBatch::new().put(named(number), value.as_str());
                    if written(&mut giver, &mut taker, writes) {
                        let _was = model.insert(named(number), value.into_bytes());
                    }
                }
                Step::Delete(number) => {
                    let writes = WriteBatch::new().delete(named(number));
                    if written(&mut giver, &mut taker, writes) {
                        let _was = model.remove(&named(number));
                    }
                }
                Step::Open => drop(taker.try_apply(Command::Hand(Hand::Open(passage(1))))),
                Step::Stage if giver.holds() => {
                    let missing = giver.manifest().missing(&taker.manifest());
                    if let Some(one) = missing.into_iter().next() {
                        let piece = cut(one, &giver.state);
                        let _outcome = taker.apply(Command::Hand(Hand::Stage(TxnId::new(1), piece)));
                    }
                }
                Step::Still => drop(giver.try_apply(Command::Hand(Hand::Still(passage(1))))),
                Step::Give | Step::Take if giver.holds() => {
                    let contents = giver.manifest().contents();
                    if matches!(step, Step::Give) {
                        let _outcome = giver.prepare(1, Way::Give, contents);
                    } else {
                        let _outcome = taker.prepare(1, Way::Take, contents);
                    }
                }
                Step::Commit => {
                    let ready = [&giver, &taker]
                        .map(|side| side.state.kv().prepared(TxnId::new(1)).cloned());
                    if let [Some(give), Some(take)] = ready
                        && give.outline() == take.outline()
                    {
                        let commit = giver.decide(1, Decision::Commit(Moments::since(Deadline::from_millis(2))));
                        let Outcome::Decided(at) = commit else {
                            panic!("{commit:?}");
                        };
                        decided = Some(Decision::Committed(at.moment()));
                    }
                }
                Step::Abort if decided.is_none() => {
                    let _outcome = giver.decide(1, Decision::Abort);
                    decided = Some(Decision::Abort);
                }
                Step::Settle => {
                    if let Some(decision) = decided {
                        let _outcome = taker.decide(1, decision);
                    }
                }
                Step::Sweep => {
                    drop(giver.apply(Command::Hand(Hand::Sweep)));
                    drop(taker.apply(Command::Hand(Hand::Sweep)));
                }
                Step::Stage | Step::Give | Step::Take | Step::Abort => {}
            }
            prop_assert!(!(giver.holds() && taker.holds()), "held twice");
            if giver.holds() {
                prop_assert_eq!(giver.values(), model.clone());
            } else {
                prop_assert_eq!(taker.values(), model.clone(), "taken, or ready");
            }
        }
    }
}

/// Both halves of a shard that splits have the pages of its graph, and write
/// their own a little at a time as they are swept, while it changes.
#[test]
fn the_halves_of_a_graph_are_written_afresh_as_they_are_swept() {
    let state = ShardState::new(Shard::whole(SPACE, ShardId::new(1)), KvState::default());
    let mut low = Side { state, clock: 1 };
    let mut next = 1_u64;
    let mut make = |on: &mut ShardState, change| {
        next += 1;
        let applied = on.apply(Version::new(next), Command::Graph(change)).sure();
        let Applied::Data(Outcome::Graphed { answer, .. }) = applied else {
            panic!("{applied:?}");
        };
        answer
    };
    let mut vertices = Vec::new();
    for index in 0..6_000_u32 {
        let vgp = Vgp::new(1 + 9_000 * (index % 2));
        let labels = Vec::new();
        let added = make(&mut low.state, Change::AddNode { vgp, labels });
        let Answer::Applied(GraphApplied::Added(vertex)) = added else {
            panic!("{added:?}");
        };
        // Every third edge ends in the other half.
        let to = vertices.len().checked_sub(1 + usize::from(index % 3 > 0));
        vertices.push(vertex);
        if let Some(to) = to {
            let edge = Ends::new(vertex, FOLLOWS, vertices[to]);
            let linked = make(&mut low.state, Change::AddEdge(edge));
            assert_eq!(linked, Answer::Applied(GraphApplied::Linked));
        }
    }
    let split = Split::new(key(8192, &[]), ShardId::new(2), low.state.shard().epoch());
    let (_halves, right) = low.state.split(&split, Memory::default()).sure().unwrap();
    let mut high = Side {
        state: right,
        clock: 1,
    };
    for side in [&mut low, &mut high] {
        let graph = side.state.graph();
        assert_eq!(graph.writing().count(), 1);
        let mine = |vertex: &&GlobalVertexId| graph.tract(vertex.vgp()).is_some();
        let mine: Vec<_> = vertices.iter().filter(mine).copied().collect();
        assert_eq!(mine.len(), 3_000);
        let mut follows: Vec<_> = mine.iter().map(|vertex| side.follows(*vertex)).collect();
        let mut sweeps = 0;
        while side.state.graph().writing().next().is_some() {
            let edge = Ends::new(mine[sweeps], FOLLOWS, mine[7]);
            let linked = side.apply(Command::Graph(Change::AddEdge(edge)));
            assert!(matches!(linked, Outcome::Graphed { .. }), "{linked:?}");
            follows[sweeps] += 1;
            let _swept = side.apply(Command::Hand(Hand::Sweep));
            sweeps += 1;
            assert!(sweeps < 100, "a sweep writes some");
        }
        assert!(sweeps > 1, "a little at a time");
        let after: Vec<_> = mine.iter().map(|vertex| side.follows(*vertex)).collect();
        assert_eq!(after, follows);
    }
}
