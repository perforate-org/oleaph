//! Reads as of a moment across shards ([`KvState::as_of`]), against the
//! order of the commits' moments: `specs/snapshot/snapshot.qnt` in code.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use criterion as _;
use oleaph_itf as _;
use oleaph_storage::{
    Abort, Command, Deadline, Decide, Decision, Draft, KeyRow, KvState, Lifetime, Moments, Outcome,
    Outline, Part, Prepare, Primary, Retention, SpaceId, Sure as _, TxnId, Unsettled, Version,
    WriteBatch,
};
use proptest::prelude::*;
use tempfile as _;

const DEADLINE: Deadline = Deadline::from_millis(1_000_000);

const fn moment(nanos: u64) -> Deadline {
    Deadline::from_nanos(nanos)
}

/// A shard, the versions its commands applied at and the time they carry.
struct Shard {
    state: KvState,
    version: u64,
    now: u64,
}

impl Shard {
    fn new() -> Self {
        Self {
            state: KvState::default(),
            version: 0,
            now: 1,
        }
    }

    fn apply(&mut self, command: Command) -> Outcome {
        self.version += 1;
        let foreseen = self.state.now_after(moment(self.now), &command);
        let outcome = self
            .state
            .apply_at(Version::new(self.version), moment(self.now), command)
            .sure();
        assert_eq!(self.state.now(), foreseen, "the clock as foreseen");
        outcome
    }

    fn put(&mut self, key: &str, value: &str) -> Outcome {
        self.apply(Command::Kv(WriteBatch::new().put(key, value)))
    }

    fn as_of(&self, at: u64, key: &str) -> Option<String> {
        let view = self.state.as_of(moment(at)).unwrap();
        let value = view.get(key.as_bytes()).sure();
        let mut keys = KeyRow::new();
        for one in ["", key, key, "~"] {
            keys.push(one.as_bytes());
        }
        let mut together = vec![None; keys.len()];
        view.get_each(&keys, |place, found| {
            together[place] = found.map(<[u8]>::to_vec);
        })
        .sure();
        let alone = value.as_deref().map(<[u8]>::to_vec);
        assert_eq!(together[1..], [alone.clone(), alone, None], "{key}");
        let value = value?;
        Some(String::from_utf8(value.into_owned()).unwrap())
    }
}

/// A transaction that writes `key` on each of two shards: its parts.
struct Across {
    id: u128,
    parts: [Part; 2],
}

fn primary() -> Primary {
    Primary::new(SpaceId::DEFAULT, "k")
}

impl Across {
    fn new(id: u128, key: &str) -> Self {
        let part = |shard: u32| {
            let mut draft = Draft::new(Version::ZERO);
            draft.put(key, format!("t{id}"));
            draft.into_part(SpaceId::new(shard))
        };
        Self {
            id,
            parts: [part(0), part(1)],
        }
    }

    fn prepare(&self, shard: &mut Shard, on: usize) -> Outcome {
        let outline = Outline::of(self.parts.iter().map(|part| part.digest().unwrap())).unwrap();
        let part = self.parts[on].clone();
        let id = TxnId::new(self.id);
        shard.apply(Command::Prepare(Prepare::new(
            id,
            primary(),
            DEADLINE,
            outline,
            part,
        )))
    }

    fn decide(&self, shard: &mut Shard, decision: Decision) -> Outcome {
        let id = TxnId::new(self.id);
        shard.apply(Command::Decide(Decide::new(
            id,
            primary(),
            DEADLINE,
            decision,
        )))
    }
}

fn stamped(outcome: &Outcome) -> u64 {
    match outcome {
        Outcome::Prepared { moments, .. } => moments.first().before().nanos(),
        Outcome::Decided(at) => at.moment().nanos(),
        other @ (Outcome::Committed(_) | Outcome::Aborted(_) | _) => {
            panic!("neither prepared nor committed: {other:?}")
        }
    }
}

/// Two shards that committed `a` across them, the second told late.
fn told_late() -> [Shard; 2] {
    let [mut first, mut second] = [Shard::new(), Shard::new()];
    first.now = 5;
    second.now = 7;
    let across = Across::new(1, "a");
    let parts = [
        across.prepare(&mut first, 0),
        across.prepare(&mut second, 1),
    ];
    assert_eq!(
        parts.map(|part| stamped(&part)),
        [5, 7],
        "as each clock says"
    );
    let decided = across.decide(&mut first, Decision::Commit(Moments::since(moment(8))));
    assert_eq!(stamped(&decided), 8, "past the later part");
    assert_eq!(first.state.now(), moment(8), "the clock moved up to it");
    second.now = 20;
    let _written = second.put("b", "between");
    let told = across.decide(&mut second, Decision::Committed(moment(8)));
    assert_eq!(stamped(&told), 8, "the primary's moment");
    [first, second]
}

#[test]
fn a_shard_told_late_shows_a_commit_as_of_its_moment() {
    let [mut first, mut second] = told_late();
    first.now = 30;
    second.now = 30;
    let _later = [first.put("a", "later"), second.put("a", "later")];
    for shard in [&first, &second] {
        assert_eq!(shard.as_of(7, "a"), None, "before");
        assert_eq!(shard.as_of(8, "a").as_deref(), Some("t1"), "at");
        assert_eq!(shard.as_of(29, "a").as_deref(), Some("t1"), "since");
    }
    assert_eq!(second.as_of(19, "b"), None, "not what applied before it");
    assert_eq!(second.as_of(20, "b").as_deref(), Some("between"));
    let entries = |at| {
        let view = second.state.as_of(moment(at)).unwrap();
        let all = view.range(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded);
        all.map(|entry| String::from_utf8(entry.sure().0.into_owned()).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(entries(8), ["a"], "a scan shows it too");
    assert_eq!(entries(20), ["a", "b"]);
}

#[test]
fn late_commits_survive_the_encoding_and_are_part_of_the_state() {
    let [_, second] = told_late();
    let mut encoded = Vec::new();
    second.state.encode(&mut encoded).unwrap();
    let decoded = KvState::decode(&mut oleaph_codec::Reader::new(&encoded)).unwrap();
    assert_eq!(decoded, second.state);
    let view = decoded.as_of(moment(8)).unwrap();
    assert_eq!(view.get(b"a").sure().as_deref(), Some(b"t1".as_slice()));
}

#[test]
fn a_moment_is_open_while_something_may_commit_by_it() {
    let mut shard = Shard::new();
    shard.now = 5;
    let _written = shard.put("a", "1");
    assert_eq!(shard.state.closed(), moment(4), "more may apply at 5");
    let open = |closed| Unsettled::Open {
        closed: moment(closed),
    };
    assert_eq!(shard.state.as_of(moment(5)).unwrap_err(), open(4));
    let across = Across::new(1, "b");
    let _prepared = across.prepare(&mut shard, 0);
    shard.now = 9;
    let _rewritten = shard.put("a", "2");
    assert_eq!(shard.state.closed(), moment(5), "it commits past 5");
    let held = Abort::Held {
        by: TxnId::new(1),
        primary: primary(),
        deadline: DEADLINE,
    };
    assert_eq!(shard.state.held_before(moment(6)), Some(held));
    assert_eq!(shard.state.held_before(moment(5)), None);
    assert_eq!(shard.state.as_of(moment(6)).unwrap_err(), open(5));
    let again = across.prepare(&mut shard, 0);
    assert_eq!(stamped(&again), 5, "the moment it was first prepared at");
    let _aborted = across.decide(&mut shard, Decision::Abort);
    assert_eq!(shard.state.closed(), moment(8), "nothing is held any more");
    assert_eq!(shard.state.held_before(moment(9)), None);
}

#[test]
fn what_only_read_here_changes_nothing_though_it_is_held() {
    let mut shard = Shard::new();
    shard.now = 5;
    let _written = shard.put("a", "1");
    let mut reads = Draft::new(Version::new(1));
    reads.note_read(b"a");
    let [_, writes] = Across::new(1, "b").parts;
    let parts = [reads.into_part(SpaceId::new(0)), writes];
    let _reading = Across { id: 1, parts }.prepare(&mut shard, 0);
    assert!(shard.state.held_before(moment(6)).is_some());
    assert!(!shard.state.may_change_before(moment(6)));
    shard.now = 7;
    let across = Across::new(2, "b");
    let _prepared = across.prepare(&mut shard, 0);
    assert!(!shard.state.may_change_before(moment(7)), "prepared at 7");
    assert!(shard.state.may_change_before(moment(8)));
    let _aborted = across.decide(&mut shard, Decision::Abort);
    assert!(!shard.state.may_change_before(moment(8)));
}

#[test]
fn a_moment_past_the_retention_is_forgotten() {
    let mut shard = Shard::new();
    shard.state = KvState::new(Retention::new(std::num::NonZeroU64::new(2).unwrap()));
    for now in 1..=6 {
        shard.now = now * 10;
        let _written = shard.put("a", &now.to_string());
    }
    assert_eq!(
        shard.state.as_of(moment(39)).unwrap_err(),
        Unsettled::Forgotten
    );
    assert_eq!(shard.as_of(40, "a").as_deref(), Some("4"));
    assert_eq!(shard.as_of(59, "a").as_deref(), Some("5"));
}

#[test]
fn a_read_as_of_a_moment_judges_deadlines_at_it() {
    let mut shard = Shard::new();
    let until = Lifetime::Until(moment(10));
    let batch = WriteBatch::new().put_for("a", "1", until);
    let _written = shard.apply(Command::Kv(batch));
    shard.now = 20;
    let _later = shard.put("b", "1");
    assert_eq!(shard.as_of(9, "a").as_deref(), Some("1"));
    assert_eq!(shard.as_of(10, "a"), None);
}

#[test]
fn a_commit_far_past_the_clock_is_refused_and_stays_prepared() {
    // Ten seconds, in nanoseconds, past a clock at one.
    let furthest = 10_000_000_001;
    let skewed = |id| Outcome::Aborted(Abort::Skewed(TxnId::new(id)));
    let across = Across::new(1, "a");
    let past = |at| Decision::Commit(Moments::since(at));
    for far in [past, Decision::Committed] {
        let mut shard = Shard::new();
        let _prepared = across.prepare(&mut shard, 0);
        assert_eq!(
            across.decide(&mut shard, far(moment(furthest + 1))),
            skewed(1),
            "too far"
        );
        assert!(shard.state.is_locked(), "still prepared");
        assert_eq!(shard.state.now(), moment(1), "the clock stands");
        let near = across.decide(&mut shard, far(moment(furthest)));
        assert_eq!(stamped(&near), furthest, "as far as a clock follows");
        let next = Across::new(2, "b");
        let _next = next.prepare(&mut shard, 0);
        let again = next.decide(&mut shard, far(moment(furthest + 1)));
        assert_eq!(again, skewed(2), "one commit does not let the next further");
    }
}

/// A step of a run of two shards.
#[derive(Debug, Clone, Copy)]
enum Step {
    /// One shard writes a key.
    Put(usize, usize),
    /// A shard's clock moves on.
    Tick(usize, u64),
    /// A transaction across both starts to prepare, a key of its own.
    Start(usize),
    /// The transaction prepares its part on the shard.
    Prepare(usize),
    /// Its primary, the first shard, commits it.
    Commit,
    /// The second shard is told.
    Tell,
    /// Both shards are read as of a moment, this far behind the closed.
    Read(u64),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0_usize..2, 0_usize..3).prop_map(|(shard, key)| Step::Put(shard, key)),
        3 => (0_usize..2, 1_u64..6).prop_map(|(shard, by)| Step::Tick(shard, by)),
        1 => (0_usize..3).prop_map(Step::Start),
        2 => (0_usize..2).prop_map(Step::Prepare),
        2 => Just(Step::Commit),
        2 => Just(Step::Tell),
        2 => (0_u64..4).prop_map(Step::Read),
    ]
}

const KEYS: [&str; 3] = ["a", "b", "c"];

/// A commit of the run: its moment, the shard and key it wrote, and the
/// value.
type Commit = (u64, (usize, usize), String);

/// The transaction under way: its key, the moments its parts prepared at
/// and the one it committed at.
type Running = (Across, usize, [Option<u64>; 2], Option<u64>);

/// What `place`, a key of a shard, holds once the commits up to `at` applied in the
/// order of their moments.
fn ordered(commits: &[Commit], place: (usize, usize), at: u64) -> Option<String> {
    commits
        .iter()
        .filter(|(made, wrote, _)| *made <= at && *wrote == place)
        .max_by_key(|(made, ..)| *made)
        .map(|(.., value)| value.clone())
}

proptest! {
    #[test]
    fn reads_as_of_a_moment_see_the_commits_up_to_it_in_order(
        steps in proptest::collection::vec(step(), 0..60),
    ) {
        let mut shards = [Shard::new(), Shard::new()];
        let mut commits: Vec<Commit> = Vec::new();
        let mut reads = Vec::new();
        let mut running: Option<Running> = None;
        for (index, step) in (1_u128..).zip(steps) {
            match (step, &mut running) {
                (Step::Put(shard, key), _) => {
                    let value = format!("p{index}");
                    let now = shards[shard].now.max(shards[shard].state.now().nanos());
                    if matches!(shards[shard].put(KEYS[key], &value), Outcome::Committed(_)) {
                        commits.push((now, (shard, key), value));
                    }
                }
                (Step::Tick(shard, by), _) => {
                    shards[shard].now += by;
                    let _ticked = shards[shard].apply(Command::Kv(WriteBatch::new()));
                }
                (Step::Start(key), None) => {
                    running = Some((Across::new(index, KEYS[key]), key, [None; 2], None));
                }
                (Step::Prepare(part), Some((across, _, prepared, None))) => {
                    let outcome = across.prepare(&mut shards[part], part);
                    // Only blind writes, and one transaction at a time.
                    prepared[part] = Some(stamped(&outcome));
                }
                (Step::Commit, Some((across, key, [Some(a), Some(b)], committed @ None))) => {
                    let past = moment((*a).max(*b)).next();
                    let at = stamped(&across.decide(&mut shards[0], Decision::Commit(Moments::since(past))));
                    *committed = Some(at);
                    let value = format!("t{}", across.id);
                    commits.push((at, (0, *key), value.clone()));
                    commits.push((at, (1, *key), value));
                }
                (Step::Tell, Some((across, _, _, Some(at)))) => {
                    let decision = Decision::Committed(moment(*at));
                    prop_assert_eq!(stamped(&across.decide(&mut shards[1], decision)), *at);
                    running = None;
                }
                (Step::Read(behind), _) => {
                    for (on, shard) in shards.iter().enumerate() {
                        let at = shard.state.closed().nanos().saturating_sub(behind);
                        for (key, name) in KEYS.iter().enumerate() {
                            reads.push((at, on, key, shard.as_of(at, name)));
                        }
                    }
                }
                _ => {}
            }
        }
        for (on, shard) in shards.iter().enumerate() {
            for at in 0..=shard.state.closed().nanos() {
                for (key, name) in KEYS.iter().enumerate() {
                    reads.push((at, on, key, shard.as_of(at, name)));
                }
            }
        }
        for (at, on, key, seen) in reads {
            prop_assert_eq!(seen, ordered(&commits, (on, key), at), "{} of {} as of {}", KEYS[key], on, at);
        }
    }
}
