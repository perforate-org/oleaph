//! The carrier between two shards' real states, with calls lost and other
//! work in the way.

use std::collections::BTreeMap;

use futures_util::FutureExt as _;
use oleaph_graph::{Change, Vgp};
use oleaph_meta::Assurance;
use oleaph_shard::{Applied, Epoch, Manifest, Shard, ShardId, ShardState, SpaceId};
use oleaph_storage::group::beside;
use oleaph_storage::{
    Abort, Command, Deadline, Draft, End, Hand, KvState, Outcome, Outline, Prepare, Primary, Span,
    Sure as _, TxnId, Version, WriteBatch,
};
use parking_lot::Mutex;

use super::CARRY_LEFT;
use crate::across::Coordinator;
use crate::remote::{Call, Moved, Moving, Reply};
use crate::shards::{Error, Shards};

const SPACE: SpaceId = SpaceId::DEFAULT;
/// It holds the keys before `m`, and the other shard the rest.
const GIVER: ShardId = ShardId::new(1);
const TAKER: ShardId = ShardId::new(2);

/// A step of the carrier, told by what it asks of which shard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Begin,
    Manifest(ShardId),
    Piece,
    Apart,
    Open,
    Stage,
    Still,
    Prepare(ShardId),
    Decide(ShardId),
    /// How far the transaction came on this shard, proved.
    Prove(ShardId),
    /// To decide, on a proof of how far it came on the other shard.
    Grounded(ShardId),
}

impl Step {
    fn of(shard: ShardId, call: &Call) -> Self {
        match call {
            Call::Begin => Self::Begin,
            Call::Moving(Moving::Manifest(_)) => Self::Manifest(shard),
            Call::Moving(Moving::Piece(_)) => Self::Piece,
            Call::Propose(Command::Hand(Hand::Apart(_))) => Self::Apart,
            Call::Propose(Command::Hand(Hand::Open(_))) => Self::Open,
            Call::Propose(Command::Hand(Hand::Stage(..))) => Self::Stage,
            Call::Propose(Command::Hand(Hand::Still(_))) => Self::Still,
            Call::Propose(Command::Prepare(_)) => Self::Prepare(shard),
            Call::Propose(Command::Decide(_)) => Self::Decide(shard),
            Call::Txn(..) => Self::Prove(shard),
            Call::Grounded(..) => Self::Grounded(shard),
            other @ (Call::Propose(_) | _) => panic!("no step of a carrier: {other:?}"),
        }
    }
}

/// What comes between, once, right before the first call of a step.
struct Between {
    step: Step,
    /// Runs on the giver: a write, or a part prepared.
    command: Command,
}

/// Two shards, and what gets in the carrier's way.
struct Two {
    states: Mutex<BTreeMap<ShardId, ShardState>>,
    assurance: Option<Assurance>,
    clock: Mutex<u64>,
    /// How much later it is after each piece staged.
    slow: u64,
    between: Mutex<Option<Between>>,
    /// How it came out.
    met: Mutex<Option<Outcome>>,
    /// Calls of this step get no answer, and do nothing.
    lost: Option<Step>,
    steps: Mutex<Vec<Step>>,
    /// The transaction and the deadline each step that says them names.
    named: Mutex<Vec<(TxnId, Deadline)>>,
}

impl Two {
    fn new() -> Self {
        Self::cut(b"m".to_vec())
    }

    /// Those of which the taker's keys begin at `middle`.
    fn cut(middle: Vec<u8>) -> Self {
        let before = Span::new("", End::Before(middle.clone())).unwrap();
        let after = Span::new(middle, End::Unbounded).unwrap();
        let states = [(GIVER, before), (TAKER, after)].map(|(id, span)| {
            let shard = Shard::new(SPACE, id, span, Epoch::new(1));
            (id, ShardState::new(shard, KvState::default()))
        });
        let two = Self {
            states: Mutex::new(BTreeMap::from(states)),
            assurance: Some(Assurance::Cft),
            clock: Mutex::new(1_000),
            slow: 0,
            between: Mutex::new(None),
            met: Mutex::new(None),
            lost: None,
            steps: Mutex::new(Vec::new()),
            named: Mutex::new(Vec::new()),
        };
        let batch = ["a", "b", "c"]
            .iter()
            .fold(WriteBatch::new(), |batch, key| {
                batch.put(*key, format!("{key} at first"))
            });
        let _put = two.apply(GIVER, Command::Kv(batch)).unwrap();
        two
    }

    /// What `look` makes of the state of `shard`.
    fn with<T>(&self, shard: ShardId, look: impl FnOnce(&mut ShardState) -> T) -> T {
        look(self.states.lock().get_mut(&shard).unwrap())
    }

    /// Applies `command` on `shard`: `None` when it holds not all of it.
    fn apply(&self, shard: ShardId, command: Command) -> Option<Outcome> {
        let now = Deadline::from_millis(*self.clock.lock());
        let applied = self.with(shard, |state| {
            let next = state.kv().version().get().checked_add(1);
            let version = Version::new(next.unwrap());
            state.apply_noting(version, now, command, |_| {}).sure()
        });
        match applied {
            Applied::Data(outcome) => Some(outcome),
            Applied::Misrouted(_) => None,
            other @ (Applied::Split(_) | Applied::Locked | _) => panic!("{other:?}"),
        }
    }

    /// The value of `key` on `shard`: `None` when it does not hold the key.
    fn value(&self, shard: ShardId, key: &str) -> Option<Vec<u8>> {
        self.with(shard, |state| {
            let held = state.shard().keys().contains(key.as_bytes());
            let value = state.kv().get(key.as_bytes()).sure();
            value.filter(|_| held).map(std::borrow::Cow::into_owned)
        })
    }

    /// Hands the keys from `b` up to `d` to the taker.
    fn hand_over(&self) -> Result<Version, Error> {
        Coordinator::new(self)
            .hand_over(SPACE, &span(), TAKER)
            .now_or_never()
            .unwrap()
    }

    fn times(&self, step: Step) -> usize {
        self.steps
            .lock()
            .iter()
            .filter(|each| **each == step)
            .count()
    }
}

impl Shards for Two {
    fn locate(&self, _space: SpaceId, key: &[u8]) -> Option<ShardId> {
        [GIVER, TAKER]
            .into_iter()
            .find(|id| self.with(*id, |state| state.shard().keys().contains(key)))
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        self.assurance
    }

    async fn refresh(&self) -> Vec<Shard> {
        let states = self.states.lock();
        states.values().map(|state| state.shard().clone()).collect()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let step = Step::of(shard, &call);
        self.steps.lock().push(step);
        let between = self.between.lock().take_if(|between| between.step == step);
        if let Some(Between { command, .. }) = between {
            *self.met.lock() = self.apply(GIVER, command);
        }
        if self.lost == Some(step) {
            return None;
        }
        if step == Step::Stage {
            let mut clock = self.clock.lock();
            *clock = clock.checked_add(self.slow).unwrap();
        }
        match call {
            Call::Begin => Some(self.with(shard, |state| Reply::Begun {
                shard: state.shard().clone(),
                at: state.kv().version(),
            })),
            Call::Moving(asked) => {
                let moved = self.with(shard, |state| read(state, asked));
                Some(Reply::Moved(Box::new(moved)))
            }
            Call::Propose(command) => {
                self.named.lock().extend(named(&command));
                self.apply(shard, command).map(Reply::Applied)
            }
            // The other shard's word: which one's, for want of a proof.
            Call::Txn(..) => Some(Reply::Certified(shard.get().to_le_bytes().to_vec())),
            Call::Grounded(command, proofs) => {
                let other = if shard == GIVER { TAKER } else { GIVER };
                assert_eq!(proofs, [other.get().to_le_bytes()], "the other's proof");
                self.apply(shard, *command).map(Reply::Applied)
            }
            other @ (Call::Get { .. } | _) => panic!("no step of a carrier: {other:?}"),
        }
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(*self.clock.lock())
    }

    async fn pause(&self, length: std::time::Duration) {
        let mut clock = self.clock.lock();
        let length = u64::try_from(length.as_millis()).unwrap();
        *clock = clock.checked_add(length).unwrap();
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }
}

/// The transaction and the deadline `command`, a step, names, if any.
fn named(command: &Command) -> Option<(TxnId, Deadline)> {
    if let Command::Hand(Hand::Apart(passage) | Hand::Open(passage) | Hand::Still(passage)) =
        command
    {
        Some((passage.id(), passage.deadline()))
    } else if let Command::Prepare(prepare) = command {
        Some((prepare.id(), prepare.deadline()))
    } else {
        None
    }
}

/// What `state` answers to `asked`.
fn read(state: &ShardState, asked: Moving) -> Moved {
    let both = (state.kv(), state.graph());
    match asked {
        Moving::Manifest(span) => {
            let manifest = Manifest::of(both, &span).sure().unwrap();
            manifest.map_or(Moved::Unready, Moved::Manifest)
        }
        Moving::Piece(cutting) => Moved::Piece(cutting.read(both).sure()),
    }
}

fn span() -> Span {
    Span::new("b", End::Before(b"d".to_vec())).unwrap()
}

fn put(key: &str) -> Command {
    Command::Kv(WriteBatch::new().put(key, "later"))
}

/// A transaction that writes `c` and expires at `deadline`, prepared.
fn prepared_until(deadline: u64) -> Command {
    let mut draft = Draft::new(Version::ZERO);
    draft.put("c", "never");
    let part = draft.into_part(SPACE);
    let outline = Outline::of([part.digest().unwrap()]).unwrap();
    let primary = Primary::new(SPACE, "a");
    let (id, deadline) = (TxnId::new(7), Deadline::from_millis(deadline));
    Command::Prepare(Prepare::new(id, primary, deadline, outline, part))
}

/// The span is where it was, and written as before.
fn assert_stays(two: &Two) {
    assert_eq!(two.value(TAKER, "b"), None, "the taker has none of it");
    let wrote = two.apply(GIVER, put("b"));
    assert!(matches!(wrote, Some(Outcome::Committed(_))), "{wrote:?}");
}

#[test]
fn a_span_goes_with_its_last_writes_and_leaves_the_rest() {
    let two = Two {
        between: Mutex::new(Some(Between {
            step: Step::Still,
            command: put("c"),
        })),
        ..Two::new()
    };
    let at = two.hand_over().unwrap();
    assert!(at > Version::ZERO, "the giver's version");
    assert_eq!(two.value(GIVER, "a"), Some(b"a at first".to_vec()), "stays");
    assert_eq!(two.value(GIVER, "b"), None, "gone");
    assert_eq!(two.value(TAKER, "b"), Some(b"b at first".to_vec()), "came");
    assert_eq!(
        two.value(TAKER, "c"),
        Some(b"later".to_vec()),
        "as it was last"
    );
    assert_eq!(two.times(Step::Still), 1, "held still once");
    assert_eq!(two.times(Step::Decide(TAKER)), 1, "the taker was told");
}

/// Whether `state` has a graph with something in it for the partition `vgp`.
fn has_graph(state: &ShardState, vgp: Vgp) -> bool {
    let graph = state.graph();
    let tract = graph.tract(vgp);
    tract.is_some_and(|tract| graph.footprints().any(|(at, _)| tract.contains(at)))
}

/// The giver's vertices are in one graph, whatever their partitions: those
/// that go get one of their own first, and again when a vertex came between.
#[test]
fn partitions_go_out_of_the_graph_they_were_in_with_others() {
    let added = |vgp| {
        let vgp = Vgp::new(vgp);
        let labels = Vec::new();
        Command::Graph(Change::AddNode { vgp, labels })
    };
    let [start, end] = [2, 4].map(|vgp| beside(Vgp::new(vgp)).to_vec());
    let goes = Span::new(start, End::Before(end)).unwrap();
    for (step, vgps) in [(None, vec![1, 2, 3, 4]), (Some(Step::Still), Vec::new())] {
        let two = Two {
            between: Mutex::new(step.map(|step| Between {
                step,
                command: added(3),
            })),
            ..Two::cut(beside(Vgp::new(8)).to_vec())
        };
        for vgp in vgps {
            let _added = two.apply(GIVER, added(vgp)).unwrap();
        }
        let handed = Coordinator::new(&two)
            .hand_over(SPACE, &goes, TAKER)
            .now_or_never()
            .unwrap();
        assert!(handed.is_ok(), "{handed:?}");
        assert!(two.times(Step::Apart) > 0, "it was in a graph with others");
        let has = |shard, vgp| two.with(shard, |state| has_graph(state, Vgp::new(vgp)));
        assert!(has(TAKER, 3) && !has(GIVER, 3), "it went");
        assert_eq!(has(GIVER, 1), step.is_none(), "it stays");
        assert!(!has(TAKER, 1));
    }
}

#[test]
fn a_write_waits_only_once_the_span_is_held_still() {
    for (step, waits) in [(Step::Still, false), (Step::Prepare(GIVER), true)] {
        let two = Two {
            between: Mutex::new(Some(Between {
                step,
                command: put("b"),
            })),
            ..Two::new()
        };
        let _at = two.hand_over().unwrap();
        let met = two.met.lock().take().unwrap();
        let held = matches!(
            met,
            Outcome::Aborted(Abort::Held { .. } | Abort::Locked { .. })
        );
        assert_eq!(held, waits, "{met:?} before {step:?}");
    }
}

#[test]
fn a_part_its_coordinator_left_is_resolved_and_passed() {
    let two = Two::new();
    let prepared = two.apply(GIVER, prepared_until(1_250)).unwrap();
    assert!(matches!(prepared, Outcome::Prepared { .. }), "{prepared:?}");
    let _at = two.hand_over().unwrap();
    assert!(two.times(Step::Still) > 1, "waited for its deadline");
    assert_eq!(two.value(TAKER, "c"), Some(b"c at first".to_vec()), "came");
}

#[test]
fn a_part_that_stays_keeps_the_span_where_it_is() {
    let two = Two::new();
    let _prepared = two.apply(GIVER, prepared_until(1_000_000)).unwrap();
    let refused = two.hand_over();
    assert!(
        matches!(
            refused,
            Err(Error::Refused(Abort::Held { .. } | Abort::Locked { .. }))
        ),
        "{refused:?}"
    );
    assert_stays(&two);
}

#[test]
fn a_span_whose_shards_fall_silent_stays() {
    for lost in [
        Step::Begin,
        Step::Open,
        Step::Manifest(GIVER),
        Step::Manifest(TAKER),
        Step::Stage,
        Step::Still,
        Step::Prepare(GIVER),
        Step::Prepare(TAKER),
    ] {
        let two = Two {
            lost: Some(lost),
            ..Two::new()
        };
        assert_eq!(two.hand_over(), Err(Error::Unanswered), "without {lost:?}");
        assert_stays(&two);
    }
}

#[test]
fn a_giver_that_does_not_say_leaves_it_uncertain() {
    let two = Two {
        lost: Some(Step::Decide(GIVER)),
        ..Two::new()
    };
    assert_eq!(two.hand_over(), Err(Error::Uncertain));
    assert_eq!(
        two.times(Step::Decide(TAKER)),
        0,
        "the taker is told nothing"
    );
}

#[test]
fn a_taker_not_told_of_the_commit_does_not_undo_it() {
    let two = Two {
        lost: Some(Step::Decide(TAKER)),
        ..Two::new()
    };
    assert!(two.hand_over().is_ok(), "the giver decided");
    assert_eq!(two.value(GIVER, "b"), None, "gone");
}

#[test]
fn the_taker_expects_it_as_long_as_its_carrier_is_at_work() {
    let left = u64::try_from(CARRY_LEFT.as_millis()).unwrap();
    let two = Two {
        slow: left.checked_add(1).unwrap(),
        ..Two::new()
    };
    let large = (0..8).fold(WriteBatch::new(), |batch, index| {
        batch.put(format!("b{index}"), vec![7; 400_000])
    });
    let _put = two.apply(GIVER, Command::Kv(large)).unwrap();
    let first = two.hand_over();
    assert!(first.is_ok(), "{first:?}");
    assert!(two.times(Step::Stage) > 1, "several pieces");
    assert!(two.times(Step::Open) > 1, "it said so again");
    let quick = Two::new();
    let _at = quick.hand_over().unwrap();
    assert_eq!(quick.times(Step::Open), 1, "in time, it says so once");
    let compared = quick.times(Step::Manifest(GIVER));
    assert_eq!(
        compared, 2,
        "once before the span is held still, once after"
    );
}

#[test]
fn only_a_shard_that_can_give_or_take_it_is_asked_to() {
    let handing = |assurance| {
        let two = Two {
            assurance,
            ..Two::new()
        };
        let refused = two.hand_over();
        assert!(two.steps.lock().is_empty(), "no shard was asked");
        refused
    };
    assert_eq!(handing(None), Err(Error::Unmapped(SPACE)));
    assert!(matches!(
        handing(Some(Assurance::Bft)),
        Err(Error::Failed(_))
    ));
    let two = Two::new();
    let whole = Span::new("", End::Before(b"m".to_vec())).unwrap();
    for (wanted, to) in [(whole, TAKER), (span(), GIVER)] {
        let refused = Coordinator::new(&two)
            .hand_over(SPACE, &wanted, to)
            .now_or_never()
            .unwrap();
        assert!(matches!(refused, Err(Error::Failed(_))), "{refused:?}");
    }
    assert_eq!(two.times(Step::Open), 0, "nothing was begun");
}

#[cfg(feature = "bft")]
mod conveying {
    use futures_util::FutureExt as _;
    use oleaph_bft::Conveyance;
    use oleaph_meta::Assurance;
    use oleaph_shard::Shard;
    use oleaph_storage::{Deadline, Version};

    use super::{GIVER, SPACE, Step, TAKER, Two, assert_stays, span};
    use crate::across::Coordinator;
    use crate::shards::Error;

    fn shard(two: &Two, id: oleaph_shard::ShardId) -> Shard {
        two.with(id, |state| state.shard().clone())
    }

    /// The span, until `until`, between the shards as they are.
    fn conveyance(two: &Two, until: u64) -> Conveyance {
        let until = Deadline::from_millis(until);
        Conveyance::new(span(), &shard(two, GIVER), &shard(two, TAKER), until).unwrap()
    }

    fn convey(two: &Two, conveyance: &Conveyance) -> Result<Version, Error> {
        Coordinator::new(two)
            .convey(SPACE, conveyance)
            .now_or_never()
            .unwrap()
    }

    fn between_bft() -> Two {
        Two {
            assurance: Some(Assurance::Bft),
            ..Two::new()
        }
    }

    #[test]
    fn a_conveyance_is_made_in_its_one_transaction_on_each_shard_s_proof() {
        let two = between_bft();
        // Sooner than any step would name.
        let conveyance = conveyance(&two, 40_000);
        let at = convey(&two, &conveyance).unwrap();
        assert!(at > Version::ZERO, "the giver's version");
        assert_eq!(two.value(GIVER, "b"), None, "gone");
        assert_eq!(two.value(TAKER, "b"), Some(b"b at first".to_vec()), "came");
        assert_eq!(two.times(Step::Grounded(GIVER)), 1, "on a proof");
        assert_eq!(two.times(Step::Grounded(TAKER)), 1, "on a proof");
        let named = two.named.lock().clone();
        assert!(named.iter().all(|(id, _)| *id == conveyance.id()));
        let until: Vec<u64> = named.iter().map(|(_, until)| until.millis()).collect();
        assert_eq!(until, [40_000; 4], "none past it");
        // Neither shard is as the conveyance says it any more.
        assert!(matches!(convey(&two, &conveyance), Err(Error::Failed(_))));
    }

    #[test]
    fn a_step_names_no_later_a_moment_than_it_needs() {
        let two = between_bft();
        let conveyance = conveyance(&two, 1_000_000);
        let _at = convey(&two, &conveyance).unwrap();
        let named = two.named.lock().clone();
        assert!(named.iter().all(|(_, until)| until.millis() == 61_000));
    }

    #[test]
    fn a_conveyance_given_up_on_needs_no_proof_to_abort_at_the_giver() {
        let two = Two {
            lost: Some(Step::Prepare(TAKER)),
            ..between_bft()
        };
        let conveyance = conveyance(&two, 40_000);
        assert_eq!(convey(&two, &conveyance), Err(Error::Unanswered));
        assert_eq!(two.times(Step::Decide(GIVER)), 1);
        assert_eq!(two.times(Step::Grounded(TAKER)), 1, "as the giver did");
        assert_stays(&two);
    }
}
