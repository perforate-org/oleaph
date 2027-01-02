//! Trace validation: replays runs of the Quint model `specs/txn/txn.qnt`
//! against [`KvState`], to find where the model and the code part.
//!
//! A trace holds every state of one run of the model and, for each step,
//! the action taken and the choices it made. The replay is the
//! coordinators and the network: it keeps a [`KvState`] for each of the
//! model's shards, a [`Draft`] for each transaction on each shard it began
//! on, and hands each shard the command the action stands for: a
//! [`Prepare`] with the outline the action names, a [`Decide`] with the
//! decision the primary's [`Standing`] gives (`tell`, `resolve`) or the
//! one a lying coordinator picked, a read, a confirmation of a
//! transaction that only read, the one command of a transaction on
//! one shard that writes, or a [`Script`] that gets each key a
//! transaction reads and puts each it writes, each put living until its
//! transaction's deadline. A `tick` is a command stamped with a later
//! moment, a `reap` a script that reaps a key. After every step it checks, on every
//! shard, which parts are locked, with which outline, how each was
//! decided, what every key held at every version the model wrote it and
//! until when,
//! and, for each coordinator, what it read, which shards it heard prepared
//! and how it came out.
//!
//! What it leaves to the model: the ghost of the serial order, and the
//! grounds a BFT shard asks before it decides (`grounded`), which only
//! enable or disable an action here; the code that checks them is
//! `oleaph_bft`'s, and is not replayed yet.
//!
//! The traces are `specs/txn/traces/*.itf.json`, or those in the directory
//! `OLEAPH_TXN_TRACES` names; a trace's name starts with the instance of
//! the model it is a run of. `specs/txn/check.sh` makes new ones.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test code: a failure should panic with context"
)]

use oleaph_storage::Sure as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use criterion as _;
use oleaph_itf::{Step, Term, Trace, traces};
use oleaph_storage::{
    Answer as ScriptAnswer, Command, Deadline, Decide, Decided, Decision, Draft, Ends, Finished,
    KvState, Lifetime, Lives, Moments, Op, Outcome, Outline, OutlineDigest, Part, PartDigest,
    Prepare, Primary, Script, SpaceId, Stage, Standing, Stored, TxnId, Version, Watch, When, Whole,
    WriteBatch,
};
use proptest as _;
use tempfile as _;

// --- The model's constants ---

/// The constants of one instance of the model, which a trace does not
/// hold.
#[derive(Debug)]
struct Instance {
    /// Each key's shard.
    shard_of: BTreeMap<&'static str, &'static str>,
    /// What each transaction reads and writes.
    reads: BTreeMap<&'static str, Vec<&'static str>>,
    writes: BTreeMap<&'static str, Vec<&'static str>>,
    /// Each transaction's primary shard.
    primary: BTreeMap<&'static str, &'static str>,
    /// The deadline of each transaction's writes, for those whose writes
    /// do not last.
    lasts: BTreeMap<&'static str, u64>,
    /// The scripts that watch what they read before.
    watched: Vec<&'static str>,
}

impl Instance {
    /// The instance a trace named `name` is a run of.
    fn of(name: &str) -> Self {
        let instance = name.split(['-', '.']).next().unwrap_or_default();
        match instance {
            // `module two` in txn.qnt.
            "two" => Self {
                shard_of: BTreeMap::from([("x", "A"), ("y", "B"), ("z", "B")]),
                reads: BTreeMap::from([
                    ("T1", vec![]),
                    ("T2", vec!["x"]),
                    ("T3", vec!["x"]),
                    ("T4", vec!["x"]),
                    ("R", vec!["y", "z"]),
                ]),
                writes: BTreeMap::from([
                    ("T1", vec!["x", "z"]),
                    ("T2", vec!["y"]),
                    ("T3", vec!["x"]),
                    ("T4", vec!["x"]),
                    ("R", vec![]),
                ]),
                primary: BTreeMap::from([
                    ("T1", "A"),
                    ("T2", "B"),
                    ("T3", "A"),
                    ("T4", "A"),
                    ("R", "B"),
                ]),
                lasts: BTreeMap::new(),
                watched: vec![],
            },
            // `module byzantine` in txn.qnt.
            "byzantine" => Self {
                shard_of: BTreeMap::from([("x", "A"), ("z", "B")]),
                reads: BTreeMap::from([("T1", vec![]), ("T2", vec!["x"]), ("R", vec!["z"])]),
                writes: BTreeMap::from([("T1", vec!["x", "z"]), ("T2", vec!["z"]), ("R", vec![])]),
                primary: BTreeMap::from([("T1", "A"), ("T2", "B"), ("R", "B")]),
                lasts: BTreeMap::new(),
                watched: vec![],
            },
            // `module one` in txn.qnt.
            "one" => Self {
                shard_of: BTreeMap::from([("x", "A"), ("z", "B")]),
                reads: BTreeMap::from([
                    ("T1", vec![]),
                    ("T2", vec!["x"]),
                    ("D", vec!["x"]),
                    ("W", vec![]),
                    ("S", vec!["x"]),
                    ("SW", vec!["x"]),
                ]),
                writes: BTreeMap::from([
                    ("T1", vec!["x", "z"]),
                    ("T2", vec!["x"]),
                    ("D", vec!["x"]),
                    ("W", vec!["z"]),
                    ("S", vec!["x"]),
                    ("SW", vec!["x"]),
                ]),
                primary: BTreeMap::from([
                    ("T1", "A"),
                    ("T2", "A"),
                    ("D", "A"),
                    ("W", "B"),
                    ("S", "A"),
                    ("SW", "A"),
                ]),
                lasts: BTreeMap::new(),
                watched: vec!["SW"],
            },
            // `module expiry` in txn.qnt.
            "expiry" => Self {
                shard_of: BTreeMap::from([("x", "A"), ("y", "B")]),
                reads: BTreeMap::from([
                    ("V", vec![]),
                    ("T1", vec!["x"]),
                    ("S", vec!["x"]),
                    ("R", vec!["x"]),
                ]),
                writes: BTreeMap::from([
                    ("V", vec!["x"]),
                    ("T1", vec!["y"]),
                    ("S", vec!["x"]),
                    ("R", vec![]),
                ]),
                primary: BTreeMap::from([("V", "A"), ("T1", "B"), ("S", "A"), ("R", "A")]),
                lasts: BTreeMap::from([("V", 2)]),
                watched: vec![],
            },
            other => panic!("{name}: no instance {other} of txn.qnt"),
        }
    }

    /// How long `t`'s writes live (`Lasts`).
    fn lifetime(&self, t: &str) -> Lifetime {
        self.lasts.get(t).map_or(Lifetime::Lasting, |&until| {
            Lifetime::Until(Deadline::from_millis(until * MOMENT))
        })
    }

    fn shards(&self) -> BTreeSet<&'static str> {
        self.shard_of.values().copied().collect()
    }

    fn txns(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.reads.keys().copied()
    }

    /// `shardsOf`: the shards `t` reads or writes on.
    fn shards_of(&self, t: &str) -> BTreeSet<&'static str> {
        self.reads[t]
            .iter()
            .chain(&self.writes[t])
            .map(|key| self.shard_of[key])
            .collect()
    }

    /// `on`: the keys of `keys` on shard `s`.
    fn on<'a>(
        &'a self,
        keys: &'a [&'static str],
        s: &'a str,
    ) -> impl Iterator<Item = &'static str> + 'a {
        keys.iter()
            .copied()
            .filter(move |key| self.shard_of[key] == s)
    }

    fn id(&self, t: &str) -> TxnId {
        let index = self.txns().position(|name| name == t).unwrap();
        TxnId::new(u128::try_from(index).unwrap() + 1)
    }

    fn space(&self, s: &str) -> SpaceId {
        let index = self
            .shards()
            .into_iter()
            .position(|name| name == s)
            .unwrap();
        SpaceId::new(u32::try_from(index).unwrap())
    }

    /// Where `t` is decided: a key of its own on its primary shard.
    fn primary(&self, t: &str) -> Primary {
        let p = self.primary[t];
        let keys: Vec<&str> = self.reads[t]
            .iter()
            .chain(&self.writes[t])
            .copied()
            .collect();
        let key = self.on(&keys, p).next().unwrap_or(p);
        Primary::new(self.space(p), key)
    }
}

/// `Initial`: the value of a key nobody wrote.
const INITIAL: &str = "init";

/// `Forever`: the deadline of a value that lasts.
const FOREVER: i64 = 1000;

/// How many moments of the code one of the model's is: each commit across
/// shards is at least one past its parts, which the model leaves out.
const MOMENT: u64 = 1_000;

/// The start of the clock.
const START: Deadline = Deadline::ZERO;

/// When every coordinator means to decide: the model has no clock, and no
/// shard is fenced.
const DEADLINE: Deadline = Deadline::from_millis(1_000);

/// The outline a lying coordinator gives that names no part at all: one
/// that names some other part.
fn nothing() -> Outline {
    Outline::of([PartDigest::new([0; 32])]).unwrap()
}

/// The outline a shard compares with when it holds no part.
const NO_OUTLINE: OutlineDigest = OutlineDigest::new([0; 32]);

// --- The model's state, read ---

/// `Decision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Undecided,
    Commit,
    Abort,
}

impl Verdict {
    fn read(term: Term<'_>) -> Self {
        match term.variant().unwrap().0 {
            "Undecided" => Self::Undecided,
            "Commit" => Self::Commit,
            "Abort" => Self::Abort,
            other => panic!("not a Decision: {other}"),
        }
    }
}

/// `Phase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Running,
    Refusing,
    Committed,
    Aborted,
}

impl Phase {
    fn read(term: Term<'_>) -> Self {
        match term.variant().unwrap().0 {
            "Running" => Self::Running,
            "Refusing" => Self::Refusing,
            "Committed" => Self::Committed,
            "Aborted" => Self::Aborted,
            other => panic!("not a Phase: {other}"),
        }
    }

    /// How a coordinator comes out of `outcome`.
    const fn of(outcome: &Outcome) -> Self {
        if matches!(
            outcome,
            Outcome::Committed(_) | Outcome::Decided(_) | Outcome::Ran { .. }
        ) {
            Self::Committed
        } else {
            Self::Aborted
        }
    }
}

/// Whether the coordinator hears how a prepare went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    /// It sent it (`prepareWith`).
    Heard,
    /// A copy of one sent before arrived again (`redeliver`), or a whole
    /// transaction whose answer is lost (`loseWhole`).
    Lost,
}

/// A step of the model, with the choices it made.
#[derive(Debug)]
enum Action {
    Begin {
        t: String,
        s: String,
    },
    Read {
        t: String,
        k: String,
    },
    Prepare {
        t: String,
        s: String,
        o: BTreeSet<String>,
        answer: Answer,
    },
    DecidePrimary {
        t: String,
    },
    Whole {
        t: String,
        answer: Answer,
    },
    SettleLost {
        t: String,
    },
    Tell {
        t: String,
        s: String,
    },
    TellLying {
        t: String,
        s: String,
        d: Verdict,
    },
    Resolve {
        t: String,
        s: String,
    },
    Confirm {
        t: String,
    },
    CommitOne {
        t: String,
    },
    RunScript {
        t: String,
    },
    Tick {
        s: String,
    },
    Reap {
        k: String,
    },
}

impl Action {
    /// The action that led to `step`.
    fn read(step: Step<'_>, instance: &Instance) -> Self {
        let pick = |name: &str| step.pick(name).unwrap();
        let t = || text(pick("t"));
        let s = || text(pick("s"));
        let action = step.action().unwrap();
        match action {
            "begin" => Self::Begin { t: t(), s: s() },
            "read" => Self::Read {
                t: t(),
                k: text(pick("k")),
            },
            // The coordinator gives the outline of the whole transaction.
            "prepare" => Self::Prepare {
                o: instance
                    .shards_of(&t())
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
                t: t(),
                s: s(),
                answer: Answer::Heard,
            },
            "prepareLying" | "redeliver" => Self::Prepare {
                t: t(),
                s: s(),
                o: texts(pick("o")),
                answer: if action == "redeliver" {
                    Answer::Lost
                } else {
                    Answer::Heard
                },
            },
            "decidePrimary" => Self::DecidePrimary { t: t() },
            "commitWhole" => Self::Whole {
                t: t(),
                answer: Answer::Heard,
            },
            "loseWhole" => Self::Whole {
                t: t(),
                answer: Answer::Lost,
            },
            "settleLost" => Self::SettleLost { t: t() },
            "tell" => Self::Tell { t: t(), s: s() },
            "tellLying" => Self::TellLying {
                t: t(),
                s: s(),
                d: Verdict::read(pick("d")),
            },
            "resolve" => Self::Resolve { t: t(), s: s() },
            "confirm" => Self::Confirm { t: t() },
            "commitOne" => Self::CommitOne { t: t() },
            "runScript" => Self::RunScript { t: t() },
            "tick" => Self::Tick { s: s() },
            "reap" => Self::Reap { k: text(pick("k")) },
            other => panic!("unknown action {other}"),
        }
    }
}

/// How far a transaction came on a shard: the model's `locks` and
/// `decided`, or the code's [`Stage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stand {
    Untouched,
    Locked,
    Committed,
    Aborted,
}

impl Stand {
    fn of(standing: Option<&Standing>) -> Self {
        match standing.map(Standing::stage) {
            None => Self::Untouched,
            Some(Stage::Prepared { .. }) => Self::Locked,
            Some(Stage::Decided {
                decided: Decided::Committed(_),
                ..
            }) => Self::Committed,
            Some(_) => Self::Aborted,
        }
    }
}

/// `ShardState`, for one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    stand: Stand,
    outline: BTreeSet<String>,
}

/// One state of a trace: each shard's version and what it holds of each
/// transaction, each key's writes, and each coordinator.
#[derive(Debug)]
struct State {
    versions: BTreeMap<String, i64>,
    /// Each shard's clock, `0` in traces from before deadlines.
    moments: BTreeMap<String, i64>,
    held: BTreeMap<(String, String), Held>,
    /// Each key's writes: at which version of its shard, by whom, until
    /// when.
    kv: BTreeMap<String, Vec<(i64, String, i64)>>,
    /// What each transaction read of each key, the empty string for
    /// nothing yet.
    seen: BTreeMap<(String, String), String>,
    prepared: BTreeMap<String, BTreeSet<String>>,
    phase: BTreeMap<String, Phase>,
}

fn texts(set: Term<'_>) -> BTreeSet<String> {
    set.set()
        .unwrap()
        .map(|term| term.text().unwrap().to_owned())
        .collect()
}

fn text(term: Term<'_>) -> String {
    term.text().unwrap().to_owned()
}

impl State {
    fn read(step: Step<'_>) -> Self {
        let mut versions = BTreeMap::new();
        let mut moments = BTreeMap::new();
        let mut held = BTreeMap::new();
        for (s, shard) in step.var("shards").unwrap().map().unwrap() {
            let s = text(s);
            let moment = shard
                .field("moment")
                .map_or(0, |moment| moment.int().unwrap());
            let _: Option<i64> = moments.insert(s.clone(), moment);
            let _: Option<i64> =
                versions.insert(s.clone(), shard.field("version").unwrap().int().unwrap());
            let locks = texts(shard.field("locks").unwrap());
            let outlines = shard.field("outline").unwrap();
            for (t, decided) in shard.field("decided").unwrap().map().unwrap() {
                let t = text(t);
                let outline = outlines
                    .map()
                    .unwrap()
                    .find(|(u, _)| u.text().unwrap() == t)
                    .map(|(_, outline)| texts(outline))
                    .unwrap();
                let stand = match (locks.contains(&t), Verdict::read(decided)) {
                    (true, _) => Stand::Locked,
                    (false, Verdict::Undecided) => Stand::Untouched,
                    (false, Verdict::Commit) => Stand::Committed,
                    (false, Verdict::Abort) => Stand::Aborted,
                };
                let each = Held { stand, outline };
                drop(held.insert((s.clone(), t), each));
            }
        }
        let kv = step
            .var("kv")
            .unwrap()
            .map()
            .unwrap()
            .map(|(k, writes)| {
                let writes = writes
                    .list()
                    .unwrap()
                    .map(|w| {
                        // Traces from before deadlines hold lasting writes.
                        let until = w
                            .field("until")
                            .map_or(FOREVER, |until| until.int().unwrap());
                        (
                            w.field("at").unwrap().int().unwrap(),
                            text(w.field("by").unwrap()),
                            until,
                        )
                    })
                    .collect();
                (text(k), writes)
            })
            .collect();
        let mut seen = BTreeMap::new();
        let mut prepared = BTreeMap::new();
        let mut phase = BTreeMap::new();
        for (t, coordinator) in step.var("coords").unwrap().map().unwrap() {
            let t = text(t);
            for (k, value) in coordinator.field("seen").unwrap().map().unwrap() {
                drop(seen.insert((t.clone(), text(k)), text(value)));
            }
            drop(prepared.insert(t.clone(), texts(coordinator.field("prepared").unwrap())));
            let _: Option<Phase> =
                phase.insert(t, Phase::read(coordinator.field("phase").unwrap()));
        }
        Self {
            versions,
            moments,
            held,
            kv,
            seen,
            prepared,
            phase,
        }
    }
}

// --- The replay ---

/// A shard as the code runs it.
#[derive(Debug, Default)]
struct Shard {
    state: KvState,
    /// The commands applied, each at its own version.
    applied: u64,
    /// The code's version at which the model's version was first reached:
    /// the model counts locks and decisions, the code every command.
    versions: BTreeMap<i64, Version>,
    /// The moment the leader stamps on each command (`moment`).
    now: u64,
}

impl Shard {
    fn apply(&mut self, command: Command) -> Outcome {
        self.applied += 1;
        let (version, now) = (
            Version::new(self.applied),
            Deadline::from_millis(self.now * MOMENT),
        );
        self.state.apply_at(version, now, command).sure()
    }

    /// The moment its clock is at.
    const fn moment(&self) -> u64 {
        self.state.now().millis().div_euclid(MOMENT)
    }

    fn standing(&self, id: TxnId) -> Option<Standing> {
        self.state.standing(id)
    }
}

/// The outline a shard holds a transaction's part with, if any.
fn outline_of(standing: Option<&Standing>) -> Option<OutlineDigest> {
    match standing?.stage() {
        Stage::Prepared { outline, .. } => Some(outline),
        Stage::Decided { outline, .. } => outline,
        _ => panic!("a stage the replay does not know"),
    }
}

/// The lifetime of a write the model has living `until`.
fn lifetime_until(until: i64) -> Lifetime {
    if until == FOREVER {
        Lifetime::Lasting
    } else {
        Lifetime::Until(Deadline::from_millis(
            u64::try_from(until).unwrap() * MOMENT,
        ))
    }
}

/// Who wrote `value`, as the model names a value: [`INITIAL`] for none.
fn writer(value: Option<Vec<u8>>) -> String {
    value.map_or_else(
        || INITIAL.to_owned(),
        |value| String::from_utf8(value).unwrap(),
    )
}

/// Who wrote the value a get of a script answered.
fn got(answer: &ScriptAnswer) -> String {
    let ScriptAnswer::Value(value) = answer else {
        panic!("a get answers a value, not {answer:?}");
    };
    writer(value.clone())
}

/// One trace being replayed.
#[derive(Debug)]
struct Replay {
    name: String,
    instance: Instance,
    shards: BTreeMap<String, Shard>,
    /// Each transaction's draft on each shard it began on.
    drafts: BTreeMap<(String, String), Draft>,
    /// Each transaction's part on each shard, made once: a coordinator
    /// sends the same part in every prepare, whatever outline it gives.
    parts: BTreeMap<(String, String), Part>,
    /// What each coordinator saw.
    seen: BTreeMap<(String, String), String>,
    prepared: BTreeMap<String, BTreeSet<String>>,
    phase: BTreeMap<String, Phase>,
    /// The step being replayed.
    step: usize,
}

impl Replay {
    fn new(name: String) -> Self {
        let instance = Instance::of(&name);
        let shards = instance
            .shards()
            .into_iter()
            .map(|s| (s.to_owned(), Shard::default()))
            .collect();
        let phase = instance
            .txns()
            .map(|t| (t.to_owned(), Phase::Running))
            .collect();
        let prepared = instance
            .txns()
            .map(|t| (t.to_owned(), BTreeSet::new()))
            .collect();
        Self {
            name,
            instance,
            shards,
            drafts: BTreeMap::new(),
            parts: BTreeMap::new(),
            seen: BTreeMap::new(),
            prepared,
            phase,
            step: 0,
        }
    }

    fn at(&self, action: &str) -> String {
        format!("{} step {} ({action})", self.name, self.step)
    }

    fn shard(&mut self, s: &str) -> &mut Shard {
        self.shards.get_mut(s).unwrap()
    }

    /// `t`'s part on `q`: what it read there, and its writes there, each
    /// writing its name.
    fn part(&mut self, t: &str, q: &str) -> Part {
        let key = (t.to_owned(), q.to_owned());
        if let Some(part) = self.parts.get(&key) {
            return part.clone();
        }
        let mut draft = self.drafts.get(&key).cloned().unwrap_or_else(|| {
            let shard = &self.shards[q];
            Draft::new(shard.state.version())
        });
        let lifetime = self.instance.lifetime(t);
        for k in self.instance.on(&self.instance.writes[t], q) {
            draft.put_for(k, t, lifetime);
        }
        let part = draft.into_part(self.instance.space(q));
        drop(self.parts.insert(key, part.clone()));
        part
    }

    /// The outline that names `t`'s parts on the shards of `o`.
    fn outline(&mut self, t: &str, o: &BTreeSet<String>) -> Outline {
        let digests: Vec<PartDigest> = o
            .iter()
            .map(|q| self.part(t, q).digest().unwrap())
            .collect();
        Outline::of(digests).unwrap_or_else(nothing)
    }

    fn decide(&mut self, t: &str, s: &str, decision: Decision) -> Outcome {
        let decide = Decide::new(
            self.instance.id(t),
            self.instance.primary(t),
            DEADLINE,
            decision,
        );
        self.shard(s).apply(Command::Decide(decide))
    }

    /// The moments `t` may commit at for its part on `s`, if that is prepared
    /// or committed.
    fn moments(&self, t: &str, s: &str) -> Option<Moments> {
        match self.shards[s].standing(self.instance.id(t))?.stage() {
            Stage::Prepared { moments, .. } => Some(moments),
            Stage::Decided {
                decided: Decided::Committed(at),
                ..
            } => Some(Moments::past(at.moment())),
            Stage::Decided { .. } | _ => None,
        }
    }

    /// The moment a lying coordinator says `t` committed at on `p`: when it
    /// did, or when its part was prepared there.
    fn committed(&self, t: &str, p: &str) -> Option<Deadline> {
        Some(self.moments(t, p)?.first().before())
    }

    /// The commit of `t` its coordinator tells its primary: when every
    /// part may.
    fn commit(&self, t: &str) -> Decision {
        let shards = self.instance.shards_of(t).into_iter();
        let moments = shards.filter_map(|s| self.moments(t, s));
        Decision::Commit(moments.fold(Moments::past(START), Moments::and))
    }

    /// How the primary's standing decides `t`'s part on `s`: the decision
    /// `tell` and `resolve` carry.
    fn verdict(&self, t: &str, s: &str) -> Option<Decision> {
        let id = self.instance.id(t);
        let p = self.instance.primary[t];
        let outline = outline_of(self.shards[s].standing(id).as_ref()).unwrap_or(NO_OUTLINE);
        self.shards[p]
            .standing(id)?
            .decides(&self.instance.primary(t), (outline, 0))
    }

    /// Takes `action`, the step that led to the next state.
    fn take(&mut self, action: Action) {
        match action {
            Action::Begin { t, s } => {
                let read_at = self.shards[&s].state.version();
                drop(self.drafts.insert((t, s), Draft::new(read_at)));
            }
            Action::Read { t, k } => self.read(t, k),
            Action::Prepare { t, s, o, answer } => self.prepare(t, s, &o, answer),
            Action::DecidePrimary { t } => {
                let p = self.instance.primary[t.as_str()];
                let proposed = if self.phase[&t] == Phase::Refusing {
                    Decision::Abort
                } else {
                    self.commit(&t)
                };
                let outcome = self.decide(&t, p, proposed);
                let _: Option<Phase> = self.phase.insert(t, Phase::of(&outcome));
            }
            Action::Whole { t, answer } => self.whole(t, answer),
            Action::SettleLost { t } => {
                let p = self.instance.primary[t.as_str()];
                let outcome = self.decide(&t, p, Decision::Abort);
                let _: Option<Phase> = self.phase.insert(t, Phase::of(&outcome));
            }
            Action::Tell { t, s } => self.tell(&t, &s),
            Action::TellLying { t, s, d } => {
                let p = self.instance.primary[t.as_str()];
                let decision = match d {
                    Verdict::Commit if s == p => self.commit(&t),
                    Verdict::Commit => Decision::Committed(self.committed(&t, p).unwrap_or(START)),
                    Verdict::Abort | Verdict::Undecided => Decision::Abort,
                };
                let _outcome = self.decide(&t, &s, decision);
            }
            Action::Resolve { t, s } => {
                let p = self.instance.primary[t.as_str()];
                let _outcome = self.decide(&t, p, Decision::Abort);
                if s != p {
                    self.tell(&t, &s);
                }
            }
            Action::Confirm { t } => self.confirm(t),
            Action::CommitOne { t } => self.commit_one(t),
            Action::RunScript { t } => self.run_script(t),
            Action::Tick { s } => {
                let shard = self.shard(&s);
                // A commit across shards may have moved the clock on since.
                shard.now = shard.moment() + 1;
                let _outcome = shard.apply(Command::Kv(WriteBatch::new()));
            }
            Action::Reap { k } => {
                let s = self.instance.shard_of[k.as_str()];
                let reap = Script::new().then(Op::Reap {
                    key: k.into_bytes(),
                });
                let _outcome = self.shard(s).apply(Command::Script(reap));
            }
        }
    }

    /// `runScript`: `t`, on one shard, gets each key it reads and puts
    /// each it writes, as the shard applies it. A watched script read its
    /// keys before, through its draft, and watches them at its draft's
    /// version instead.
    fn run_script(&mut self, t: String) {
        let reads = self.instance.reads[t.as_str()].clone();
        let writes = self.instance.writes[t.as_str()].clone();
        let s = self.instance.shard_of[reads.iter().chain(&writes).next().unwrap()];
        let lives = match self.instance.lifetime(&t) {
            Lifetime::Until(deadline) => Lives::Ending(Ends::At(deadline)),
            Lifetime::Lasting | _ => Lives::Ending(Ends::Never),
        };
        let watched = self.instance.watched.contains(&t.as_str());
        let gets = if watched {
            let at = self.drafts[&(t.clone(), s.to_owned())].read_at();
            let keys = reads.iter().map(|k| k.as_bytes().to_vec());
            Script::new().watching(Watch::new(at, keys))
        } else {
            reads.iter().fold(Script::new(), |script, k| script.get(*k))
        };
        let script = writes.iter().fold(gets, |script, k| {
            script.then(Op::Put {
                key: k.as_bytes().to_vec(),
                value: t.as_bytes().to_vec(),
                when: When::Always,
                lives,
            })
        });
        let outcome = self.shard(s).apply(Command::Script(script));
        if !watched && let Outcome::Ran { answers, .. } = &outcome {
            for (k, answer) in reads.iter().zip(answers) {
                drop(self.seen.insert((t.clone(), (*k).to_owned()), got(answer)));
            }
        }
        let _: Option<Phase> = self.phase.insert(t, Phase::of(&outcome));
    }

    /// `commitOne`: `t`, on one shard, commits there as one command.
    fn commit_one(&mut self, t: String) {
        let s = self.instance.shard_of[self.instance.writes[t.as_str()][0]];
        let mut draft = self.drafts[&(t.clone(), s.to_owned())].clone();
        let lifetime = self.instance.lifetime(&t);
        for k in self.instance.on(&self.instance.writes[t.as_str()], s) {
            draft.put_for(k, t.as_str(), lifetime);
        }
        let Finished::Writes(transaction) = draft.finish() else {
            panic!("{}: {t} writes nothing", self.at("commitOne"));
        };
        let outcome = self.shard(s).apply(Command::Txn(transaction));
        let _: Option<Phase> = self.phase.insert(t, Phase::of(&outcome));
    }

    /// `read`: `t` reads `k` through its draft on `k`'s shard.
    fn read(&mut self, t: String, k: String) {
        let s = self.instance.shard_of[k.as_str()];
        let state = &self.shards[s].state;
        let draft = self.drafts.get_mut(&(t.clone(), s.to_owned())).unwrap();
        let value = draft.get(state, k.as_bytes()).sure().unwrap();
        drop(self.seen.insert((t, k), writer(value)));
    }

    /// `prepareWith` and `redeliver`: `t`'s part on `s`, with the outline
    /// of its parts on `o`.
    fn prepare(&mut self, t: String, s: String, o: &BTreeSet<String>, answer: Answer) {
        let outline = self.outline(&t, o);
        let part = self.part(&t, &s);
        let id = self.instance.id(&t);
        let prepare = Prepare::new(id, self.instance.primary(&t), DEADLINE, outline, part);
        let outcome = self.shard(&s).apply(Command::Prepare(prepare));
        match (answer, outcome) {
            (Answer::Lost, _) => {}
            (Answer::Heard, Outcome::Prepared { .. }) => {
                let _: bool = self.prepared.get_mut(&t).unwrap().insert(s);
            }
            // A part refused after the coordinator gave up changes nothing.
            (Answer::Heard, _) if self.phase[&t] != Phase::Running => {}
            (Answer::Heard, _) => {
                let _: Option<Phase> = self.phase.insert(t, Phase::Refusing);
            }
        }
    }

    /// `commitWhole` and `loseWhole`: `t`, all of it on its primary, commits
    /// there as one command.
    fn whole(&mut self, t: String, answer: Answer) {
        let p = self.instance.primary[t.as_str()];
        let part = self.part(&t, p);
        let (id, primary) = (self.instance.id(&t), self.instance.primary(&t));
        let whole = Whole::new(id, primary, DEADLINE, part).unwrap().unwrap();
        let outcome = self.shard(p).apply(Command::Whole(whole));
        // Of one the shard holds prepared it says nothing certain.
        if answer == Answer::Heard && !matches!(outcome, Outcome::Prepared { .. }) {
            let _: Option<Phase> = self.phase.insert(t, Phase::of(&outcome));
        }
    }

    /// `tell`: `s` decides its part of `t` as the primary's standing says.
    fn tell(&mut self, t: &str, s: &str) {
        let at = self.at("tell");
        let decision = self
            .verdict(t, s)
            .unwrap_or_else(|| panic!("{at}: the primary's standing decides nothing"));
        let _outcome = self.decide(t, s, decision);
    }

    /// `confirm`: `t`, which only read, is confirmed on the shard it read.
    fn confirm(&mut self, t: String) {
        let keys = &self.instance.reads[t.as_str()];
        let s = self.instance.shard_of[keys.first().unwrap()];
        let draft = self.drafts[&(t.clone(), s.to_owned())].clone();
        let Finished::Reads(read) = draft.finish() else {
            panic!("{}: {t} writes", self.at("confirm"));
        };
        let phase = match self.shards[s].state.confirm(&read).sure() {
            Ok(_) => Phase::Committed,
            Err(_) => Phase::Aborted,
        };
        let _: Option<Phase> = self.phase.insert(t, phase);
    }

    /// Notes the code's version for each shard's model version.
    fn note_versions(&mut self, model: &State) {
        for (s, version) in &model.versions {
            let shard = self.shard(s);
            let now = Version::new(shard.applied);
            let _: &mut Version = shard.versions.entry(*version).or_insert(now);
        }
    }

    fn compare(&mut self, model: &State, action: &str) {
        let at = self.at(action);
        for ((s, t), held) in &model.held {
            let id = self.instance.id(t);
            let standing = self.shards[s].standing(id);
            let stand = Stand::of(standing.as_ref());
            assert_eq!(stand, held.stand, "{at}: where {t} stands on {s}");
            let outline = outline_of(standing.as_ref());
            let expected =
                (!held.outline.is_empty()).then(|| self.outline(t, &held.outline).digest());
            assert_eq!(
                outline, expected,
                "{at}: the outline {s} holds {t} with ({:?})",
                held.outline
            );
        }
        for (s, moment) in &model.moments {
            let now = self.shards[s].moment();
            assert_eq!(
                i64::try_from(now).unwrap(),
                *moment,
                "{at}: the clock of {s}"
            );
        }
        for (k, writes) in &model.kv {
            let s = self.instance.shard_of[k.as_str()];
            let shard = &self.shards[s];
            let real = |version: i64| shard.versions[&version];
            let versions = shard.state.versions(k.as_bytes()).sure();
            let newest = versions
                .as_ref()
                .map_or(Version::ZERO, oleaph_storage::History::newest);
            let expected = writes
                .last()
                .map_or(Version::ZERO, |(last, ..)| real(*last));
            assert_eq!(newest, expected, "{at}: the newest write of {k}");
            for (version, by, until) in writes {
                let held = versions
                    .as_ref()
                    .and_then(|versions| versions.at(real(*version)));
                let stored = held.as_deref().and_then(Stored::read);
                // A reap is a write by `Initial`: a removal.
                let written = (by != INITIAL).then(|| (by.as_bytes(), lifetime_until(*until)));
                let found = stored.map(|stored| (stored.value(), stored.lifetime()));
                assert_eq!(found, written, "{at}: {k} at version {version}");
            }
        }
        for ((t, k), value) in &model.seen {
            let read = self
                .seen
                .get(&(t.clone(), k.clone()))
                .map_or("", String::as_str);
            assert_eq!(read, value, "{at}: what {t} read of {k}");
        }
        assert_eq!(
            self.prepared, model.prepared,
            "{at}: the shards that said they prepared"
        );
        assert_eq!(
            self.phase, model.phase,
            "{at}: how each transaction came out"
        );
    }

    fn replay(mut self, trace: &Trace) {
        let mut steps = trace.steps();
        let first = steps.next().expect("an initial state");
        let initial = State::read(first);
        self.note_versions(&initial);
        self.compare(&initial, "init");
        for after in steps {
            self.step += 1;
            self.take(Action::read(after, &self.instance));
            let model = State::read(after);
            self.note_versions(&model);
            self.compare(&model, after.action().unwrap());
        }
    }
}

#[test]
fn the_code_follows_the_model() {
    let fixed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../specs/txn/traces");
    let paths = traces("OLEAPH_TXN_TRACES", &fixed).unwrap();
    assert!(!paths.is_empty(), "no traces to replay");
    for path in paths {
        let trace = Trace::read(&path).unwrap();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Replay::new(name).replay(&trace);
    }
}
