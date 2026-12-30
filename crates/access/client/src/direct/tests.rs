//! What `Direct` sends for each command, against shards that answer from
//! a script, and how it gives up.

mod ahead;
mod flushed;
mod graph;
mod held;
mod installs;
mod listing;
mod queries;
mod ranges;
mod rows;
mod walk;
mod whole;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_codec::{Reader, put_bytes};
use oleaph_consensus::{FastId, GivenUp, NodeId, Wait, Witnessed};
use oleaph_meta::Assurance;
use oleaph_shard::{Epoch, Shard, ShardId, ShardMap, SpaceId, Split};
use oleaph_storage::{
    Abort, Answer, Command, Deadline, Failure, Hit, Interpreted, Lifetime, Outcome, Parcel,
    Primary, Script, Stamp, Stored, TxnId, Unsettled, Version, Watch, WriteBatch,
};
use parking_lot::Mutex;

use super::{Direct, Next, Watched};
use crate::remote::{
    ASKED_PASSAGES, Answered, Ask, Asking, Call, Chosen, Depth, Indexed, Indexing, Parted, Parting,
    Place, Procedure, Quality, Ranked, Ranking, Reply, Request, Routed, Search, Slicing,
};
use crate::shards::pauses::{MOST_PAUSE, TRIES};
use crate::shards::{Ended, Error, Shards, Witnesses};

/// One shard of the default space, whose leader answers each call
/// with the next reply of a script, and nothing once it runs out.
#[derive(Default)]
pub(in crate::direct) struct Scripted {
    assurance: Option<Assurance>,
    /// Where a second shard starts, if there is one.
    second: Option<&'static [u8]>,
    /// The shards there are, if not these.
    map: Option<ShardMap>,
    replies: Mutex<VecDeque<Reply>>,
    calls: Mutex<Vec<Call>>,
    /// The shard each call was made on.
    asked: Mutex<Vec<ShardId>>,
    /// The shards each look finds, and none once they run out.
    looks: Mutex<VecDeque<Vec<Shard>>>,
    pauses: Mutex<Vec<Duration>>,
    /// What each replica answers a write on the fast path as a witness,
    /// when the space takes them.
    witnesses: Option<BTreeMap<NodeId, Reply>>,
    /// How each write on the fast path ended.
    finished: Mutex<Vec<Ended>>,
    /// The writes on the fast path each next one names as given up on.
    given_up: GivenUp,
    /// How the space is searchable, if this client knows.
    searchable: Option<oleaph_storage::Searchable>,
    /// How a judge places the passages it is asked to, if one runs.
    judge: Option<Vec<crate::Placed>>,
    /// What judges were asked to order.
    judged: Mutex<Vec<crate::Judging>>,
    /// How ready each member of a shard says it is at each look, the last
    /// for good, when this client knows the members.
    readiness: Option<BTreeMap<NodeId, Mutex<VecDeque<Reply>>>>,
    /// What each member of a shard says it lacks of a body.
    lacking: Option<BTreeMap<NodeId, Reply>>,
    /// The parts of apps every member of a shard has.
    parts: BTreeMap<oleaph_storage::Digest, oleaph_storage::Packed>,
    /// What the replica beside this client applied, if there is one.
    applied: Option<(Shard, Version)>,
    /// What the replica beside this client replies to a query, if anything.
    alone: Option<Reply>,
    /// How often this client looks before it knows who holds a shard.
    unplaced: Mutex<usize>,
    /// The version of each app installed, and the fuel of a call.
    installed: Option<(oleaph_storage::Editions, oleaph_storage::Allowance)>,
    /// What the shards tell of an app's data, when that has a script of its
    /// own.
    data: Option<installs::Data>,
}

impl Scripted {
    fn new(replies: impl IntoIterator<Item = Reply>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().collect()),
            ..Self::default()
        }
    }
}

impl Shards for Scripted {
    fn locate(&self, _space: SpaceId, key: &[u8]) -> Option<ShardId> {
        if let Some(map) = &self.map {
            return Some(map.locate(key).id());
        }
        match self.second {
            Some(start) if key >= start => Some(ShardId::new(2)),
            Some(_) | None => Some(ShardId::FIRST),
        }
    }

    fn located(&self, _space: SpaceId, key: &[u8]) -> Option<Shard> {
        if let Some(map) = &self.map {
            return Some(map.locate(key).clone());
        }
        let second = self.second?;
        let (id, span) = if key >= second {
            (
                ShardId::new(2),
                oleaph_storage::Span::new(second, oleaph_storage::End::Unbounded),
            )
        } else {
            (
                ShardId::FIRST,
                oleaph_storage::Span::new("", oleaph_storage::End::Before(second.into())),
            )
        };
        Some(Shard::new(SpaceId::DEFAULT, id, span?, Epoch::ZERO))
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(self.assurance.unwrap_or(Assurance::Cft))
    }

    async fn refresh(&self) -> Vec<Shard> {
        {
            let mut unplaced = self.unplaced.lock();
            *unplaced = unplaced.saturating_sub(1);
        }
        self.looks.lock().pop_front().unwrap_or_default()
    }

    async fn call(&self, shard: ShardId, call: Call) -> Option<Reply> {
        let data = self.data.as_ref();
        if let Some(reply) = data.and_then(|data| data.answer(shard, &call)) {
            return Some(reply);
        }
        self.asked.lock().push(shard);
        self.calls.lock().push(call);
        self.replies.lock().pop_front()
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(100)
    }

    async fn pause(&self, length: Duration) {
        self.pauses.lock().push(length);
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }

    fn fast(&self, _shard: ShardId) -> Option<Witnesses> {
        let replicas = self.witnesses.as_ref()?.keys().copied().collect();
        Some(Witnesses::new(FastId::new(9, 1), replicas).giving_up(self.given_up.clone()))
    }

    fn holders(&self, _shard: ShardId) -> Option<BTreeSet<NodeId>> {
        if *self.unplaced.lock() > 0 {
            return None;
        }
        let replicas = self.readiness.as_ref()?.keys();
        Some(replicas.copied().collect())
    }

    async fn ask_one(&self, node: NodeId, request: Request) -> Option<Reply> {
        let Request::Shard(shard, call) = request else {
            return None;
        };
        if matches!(call, Call::Parting(Parting::Lacking { .. })) {
            self.calls.lock().push(call);
            return self.lacking.as_ref()?.get(&node).cloned();
        }
        if let Call::Parting(Parting::Held(digest)) = call {
            self.calls.lock().push(call);
            return Some(Reply::Parted(Parted::Held(
                self.parts.get(&digest).cloned(),
            )));
        }
        if matches!(call, Call::Publish(_)) {
            self.asked.lock().push(shard);
            self.calls.lock().push(call);
            return self.replies.lock().pop_front();
        }
        if matches!(call, Call::Readiness(_)) {
            self.calls.lock().push(call);
            let mut says = self.readiness.as_ref()?.get(&node)?.lock();
            return if says.len() > 1 {
                says.pop_front()
            } else {
                says.front().cloned()
            };
        }
        self.witnesses.as_ref()?.get(&node).cloned()
    }

    async fn alone(&self, _shard: ShardId, _query: &Call) -> Option<Reply> {
        self.alone.clone()
    }

    async fn applied(&self, _shard: ShardId) -> Option<(Shard, Version)> {
        self.applied.clone()
    }

    fn finished(&self, _write: &Witnesses, end: Ended) {
        self.finished.lock().push(end);
    }

    fn searchable(&self, _space: SpaceId) -> Option<oleaph_storage::Searchable> {
        self.searchable
    }

    fn installed(
        &self,
        _space: SpaceId,
        _app: &oleaph_storage::AppName,
    ) -> Option<(oleaph_storage::Editions, oleaph_storage::Allowance)> {
        self.installed.clone()
    }

    async fn judge(&self, judging: &crate::Judging) -> Option<Vec<crate::Placed>> {
        self.judged.lock().push(judging.clone());
        self.judge.clone()
    }
}

fn shard() -> Shard {
    Shard::whole(SpaceId::DEFAULT, ShardId::FIRST)
}

fn begun() -> Reply {
    Reply::Begun {
        shard: shard(),
        at: Version::new(4),
    }
}

/// What the one key read held, at version 4.
fn held(value: Option<&[u8]>) -> Reply {
    Reply::Values(Version::new(4), vec![value.map(<[u8]>::to_vec)])
}

fn conflict() -> Reply {
    Reply::Applied(Outcome::Aborted(Abort::Conflict {
        key: b"k".to_vec(),
        version: Version::new(5),
    }))
}

fn misrouted() -> Reply {
    Reply::Misrouted(shard())
}

#[test]
fn a_batch_on_one_shard_is_one_command() {
    let shards = Scripted::new([Reply::Applied(Outcome::Committed(Version::new(5)))]);
    let batch = WriteBatch::new().put("a", "1").delete("b");
    let written = Direct::new(&shards)
        .write(SpaceId::DEFAULT, batch.clone())
        .now_or_never()
        .expect("ready");
    assert_eq!(written, Ok(Version::new(5)), "applied");
    assert_eq!(
        *shards.calls.lock(),
        [Call::Propose(Command::Kv(batch))],
        "one call"
    );
}

fn ran(answers: Vec<Answer>) -> Reply {
    Reply::Applied(Outcome::Ran {
        at: Version::new(5),
        answers,
    })
}

fn run(shards: &Scripted, script: Script) -> Result<Vec<Answer>, Error> {
    Direct::new(shards)
        .run(SpaceId::DEFAULT, script)
        .now_or_never()
        .expect("ready")
}

#[test]
fn a_script_on_one_shard_is_one_command() {
    let shards = Scripted::new([ran(vec![Answer::Integer(1)])]);
    let script = Script::new().add("k", 1);
    assert_eq!(
        run(&shards, script.clone()),
        Ok(vec![Answer::Integer(1)]),
        "answers"
    );
    assert_eq!(
        *shards.calls.lock(),
        [Call::Propose(Command::Script(script))],
        "one call"
    );
}

#[test]
fn a_script_runs_while_what_it_watched_stands() {
    let shards = Scripted::new([ran(vec![Answer::Integer(1)])]);
    let script = Script::new().add("k", 1);
    let run = |shard| {
        Direct::new(&shards)
            .run_watching(
                SpaceId::DEFAULT,
                script.clone(),
                Watched::new(shard, Version::new(7), [b"w".to_vec()]),
            )
            .now_or_never()
            .expect("ready")
    };
    assert_eq!(run(ShardId::new(2)), Err(Error::Outdated), "they moved");
    assert!(shards.calls.lock().is_empty(), "nothing was sent");
    assert_eq!(run(ShardId::FIRST), Ok(vec![Answer::Integer(1)]), "answers");
    let watching = script
        .clone()
        .watching(Watch::new(Version::new(7), [b"w".to_vec()]));
    assert_eq!(
        *shards.calls.lock(),
        [Call::Propose(Command::Script(watching))],
        "one call"
    );
}

#[test]
fn keys_watched_apart_from_the_script_s_are_scattered() {
    let shards = Scripted {
        second: Some(b"m"),
        ..Scripted::default()
    };
    let ran = Direct::new(&shards)
        .run_watching(
            SpaceId::DEFAULT,
            Script::new().add("z", 1),
            Watched::new(ShardId::FIRST, Version::new(7), [b"a".to_vec()]),
        )
        .now_or_never()
        .expect("ready");
    assert_eq!(ran, Err(Error::Scattered), "on two shards");
}

fn script_call() -> oleaph_storage::Call {
    oleaph_storage::Call::new(
        oleaph_storage::Digest::of(b"return 1"),
        vec![b"k".to_vec()],
        Vec::new(),
    )
}

fn run_call(shards: &Scripted) -> Result<Interpreted, Error> {
    Direct::new(shards)
        .run_call(SpaceId::DEFAULT, &script_call())
        .now_or_never()
        .expect("ready")
}

#[test]
fn a_call_is_one_command_and_gives_its_reply() {
    let shards = Scripted::new([Reply::Applied(Outcome::Called {
        at: Stamp::new(Version::new(5), Deadline::ZERO),
        reply: Interpreted::Replied(b":1\r\n".to_vec()),
    })]);
    assert_eq!(
        run_call(&shards),
        Ok(Interpreted::Replied(b":1\r\n".to_vec()))
    );
    assert_eq!(
        *shards.calls.lock(),
        [Call::Propose(Command::Call(script_call()))],
        "one call"
    );
}

#[test]
fn a_procedure_whose_prefixes_lie_on_two_shards_fails_once_the_shard_says_so() {
    let procedure = oleaph_storage::Call::procedure(
        oleaph_storage::Digest::component(b"component"),
        b"p".to_vec(),
        vec![b"a".to_vec(), b"x".to_vec()],
        Vec::new(),
    );
    assert_eq!(procedure.home(), b"a".to_vec(), "its first prefix");
    let halves = shard()
        .split(&Split::new(b"m".to_vec(), ShardId::new(2), shard().epoch()))
        .expect("splits");
    let shards = Scripted::new([Reply::Misrouted(halves.left().clone())]);
    let ran = Direct::new(&shards)
        .run_call(SpaceId::DEFAULT, &procedure)
        .now_or_never()
        .expect("ready");
    assert!(matches!(ran, Err(Error::Failed(_))), "{ran:?}");
    assert_eq!(shards.calls.lock().len(), 1, "not tried again");
}

#[test]
fn a_procedure_misrouted_to_a_shard_that_does_not_hold_it_is_tried_again() {
    let procedure = oleaph_storage::Call::procedure(
        oleaph_storage::Digest::component(b"component"),
        b"p".to_vec(),
        vec![b"a".to_vec()],
        Vec::new(),
    );
    let halves = shard()
        .split(&Split::new(b"m".to_vec(), ShardId::new(2), shard().epoch()))
        .expect("splits");
    let shards = Scripted::new([
        Reply::Misrouted(halves.right().clone()),
        Reply::Applied(Outcome::Called {
            at: Stamp::new(Version::new(5), Deadline::ZERO),
            reply: Interpreted::Replied(b"ok".to_vec()),
        }),
    ]);
    let ran = Direct::new(&shards)
        .run_call(SpaceId::DEFAULT, &procedure)
        .now_or_never()
        .expect("ready");
    assert_eq!(ran, Ok(Interpreted::Replied(b"ok".to_vec())));
    assert_eq!(shards.calls.lock().len(), 2, "tried again");
}

/// The body of the app "shop" at its first version, for every digest
/// asked.
#[derive(Debug)]
struct Shop;

impl oleaph_storage::Modules for Shop {
    fn fetch(&self, _digest: oleaph_storage::Digest) -> Option<std::sync::Arc<[u8]>> {
        Some(std::sync::Arc::from(&b"shop 1"[..]))
    }
}

#[test]
fn a_call_of_an_app_whose_keys_lie_on_two_shards_runs_across_them() {
    let _fetched = oleaph_storage::fetch_modules_with(std::sync::Arc::new(Shop));
    let call = crate::fixture::call("put", &["app/shop/a", "z"]).with_shared(vec![b"z".to_vec()]);
    let halves = shard()
        .split(&Split::new(b"m".to_vec(), ShardId::new(2), shard().epoch()))
        .expect("splits");
    let run = |shards: &Scripted| {
        Direct::new(shards)
            .run_call(SpaceId::DEFAULT, &call)
            .now_or_never()
            .expect("ready")
    };
    let uninstalled = Scripted::new([Reply::Misrouted(halves.left().clone())]);
    assert_eq!(
        run(&uninstalled),
        Err(Error::Refused(Abort::Uninstalled)),
        "no app"
    );
    let prepared = || {
        Reply::Applied(Outcome::Prepared(Stamp::new(
            Version::new(5),
            Deadline::ZERO,
        )))
    };
    let committed = || {
        Reply::Applied(Outcome::Decided(Stamp::new(
            Version::new(6),
            Deadline::from_millis(1),
        )))
    };
    let shards = Scripted {
        second: Some(b"m"),
        installed: Some((
            oleaph_storage::Editions::new(oleaph_storage::Digest::component(b"shop 1")),
            oleaph_storage::Allowance::DEFAULT,
        )),
        ..Scripted::new([
            Reply::Misrouted(halves.left().clone()),
            Reply::Begun {
                shard: halves.left().clone(),
                at: Version::new(4),
            },
            Reply::Begun {
                shard: halves.right().clone(),
                at: Version::new(4),
            },
            prepared(),
            prepared(),
            committed(),
            committed(),
        ])
    };
    assert_eq!(run(&shards), Ok(Interpreted::Replied(b"ok".to_vec())));
    let writers: Vec<_> = shards
        .calls
        .lock()
        .iter()
        .filter_map(|sent| {
            if let Call::Propose(Command::Prepare(prepare)) = sent {
                let by = prepare.part().writer();
                Some(by.map(|by| (by.app().clone(), by.release().digest())))
            } else {
                None
            }
        })
        .collect();
    let by = Some((
        "shop".parse().unwrap(),
        oleaph_storage::Digest::component(b"shop 1"),
    ));
    assert_eq!(writers, [by.clone(), by], "both parts, as the app's");
}

#[test]
fn a_call_refused_is_not_tried_again() {
    let shards = Scripted::new([Reply::Applied(Outcome::Aborted(Abort::Unscripted))]);
    assert_eq!(run_call(&shards), Err(Error::Refused(Abort::Unscripted)));
    assert_eq!(shards.calls.lock().len(), 1);
}

#[test]
fn an_app_s_call_on_a_byzantine_space_waits_for_another_height() {
    let called = |replies: Vec<Reply>| {
        let shards = Scripted {
            assurance: Some(Assurance::Bft),
            ..Scripted::new(replies)
        };
        let call = crate::fixture::call("put", &["app/shop/a", "z"]);
        let ran = Direct::new(&shards)
            .run_call(SpaceId::DEFAULT, &call)
            .now_or_never()
            .expect("ready");
        (ran, shards.calls.lock().len())
    };
    let crowded = || Reply::Applied(Outcome::Aborted(Abort::Crowded));
    let done = Reply::Applied(Outcome::Called {
        at: Stamp::new(Version::new(2), Deadline::ZERO),
        reply: Interpreted::Replied(b"ok".to_vec()),
    });
    assert_eq!(
        called(vec![crowded(), done]),
        (Ok(Interpreted::Replied(b"ok".to_vec())), 2)
    );
    assert_eq!(
        called(vec![crowded(); TRIES + 1]),
        (Err(Error::Refused(Abort::Crowded)), TRIES)
    );
}

#[test]
fn a_shard_tells_how_an_app_it_installed_meets_the_web() {
    use oleaph_storage::Face;
    let app = crate::fixture::shop();
    // The space moved to another shard since.
    let faced = |reply: Reply| {
        let shards = Scripted::new([misrouted(), reply]);
        let face = Direct::new(&shards)
            .face(SpaceId::DEFAULT, &app.clone().into())
            .now_or_never()
            .expect("ready");
        assert_eq!(
            *shards.calls.lock(),
            vec![Call::Face(app.clone().into()); 2]
        );
        face
    };
    let handler = crate::Faced::new(Face::Handler, oleaph_storage::Bodies::MOST);
    let digest = oleaph_storage::Digest::component(b"handler");
    assert_eq!(faced(Reply::Face(digest, handler)), Ok((digest, handler)));
    assert_eq!(
        faced(Reply::Refused(Abort::Uninstalled)),
        Err(Error::Refused(Abort::Uninstalled))
    );
}

#[test]
fn a_call_by_digest_on_a_byzantine_space_is_refused_unsent() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::default()
    };
    assert!(matches!(run_call(&shards), Err(Error::Failed(_))));
    assert!(shards.calls.lock().is_empty(), "nothing sent");
}

#[test]
fn a_script_across_shards_is_refused() {
    let shards = Scripted {
        second: Some(b"m"),
        ..Scripted::default()
    };
    assert_eq!(
        run(&shards, Script::new().get("a").get("z")),
        Err(Error::Scattered),
        "scattered"
    );
    assert!(shards.calls.lock().is_empty(), "nothing sent");
    assert!(
        matches!(run(&shards, Script::new()), Err(Error::Failed(_))),
        "an empty script"
    );
}

#[test]
fn a_script_that_failed_is_not_tried_again() {
    let failed = Abort::Failed(Failure::NotInteger(b"k".to_vec()));
    let shards = Scripted::new([Reply::Applied(Outcome::Aborted(failed.clone()))]);
    assert_eq!(
        run(&shards, Script::new().add("k", 1)),
        Err(Error::Refused(failed)),
        "refused"
    );
    assert_eq!(shards.calls.lock().len(), 1, "one try");
}

#[test]
fn a_script_tries_again_past_a_lock_and_a_split() {
    let locked = Reply::Applied(Outcome::Aborted(Abort::Locked {
        key: b"k".to_vec(),
        by: TxnId::new(9),
        primary: Primary::new(SpaceId::DEFAULT, "k"),
        deadline: Deadline::from_millis(1_000),
    }));
    let answer = vec![Answer::Value(None)];
    let shards = Scripted::new([locked, begun(), misrouted(), ran(answer.clone())]);
    assert_eq!(run(&shards, Script::new().get("k")), Ok(answer), "ran");
    assert_eq!(
        *shards.pauses.lock(),
        [Duration::from_millis(1), Duration::from_millis(2)],
        "a pause before each try again"
    );
}

#[test]
fn a_script_that_settles_otherwise_fails() {
    let committed = Scripted::new([Reply::Applied(Outcome::Committed(Version::new(5)))]);
    assert!(
        matches!(
            run(&committed, Script::new().get("k")),
            Err(Error::Failed(_))
        ),
        "a script answers"
    );
    let answered = Scripted::new([ran(Vec::new())]);
    let written = Direct::new(&answered)
        .write(SpaceId::DEFAULT, WriteBatch::new().put("k", "v"))
        .now_or_never()
        .expect("ready");
    assert!(matches!(written, Err(Error::Failed(_))), "a batch commits");
    let silent = Scripted::new([]);
    assert_eq!(
        run(&silent, Script::new().get("k")),
        Err(Error::Uncertain),
        "no answer"
    );
}

#[test]
fn an_empty_batch_is_refused() {
    let shards = Scripted::default();
    let written = Direct::new(&shards)
        .write(SpaceId::DEFAULT, WriteBatch::new())
        .now_or_never()
        .expect("ready");
    assert!(matches!(written, Err(Error::Failed(_))), "{written:?}");
    assert!(shards.calls.lock().is_empty(), "nothing sent");
}

#[test]
fn a_change_gives_up_after_its_tries_with_doubling_pauses_up_to_the_most() {
    let script = (0..TRIES).flat_map(|_| [held(None), conflict()]);
    let shards = Scripted::new(script);
    let changed = Direct::new(&shards)
        .change(SpaceId::DEFAULT, b"k", |_| (Next::Put(b"v".to_vec()), ()))
        .now_or_never()
        .expect("ready");
    assert_eq!(changed, Err(Error::Contended), "contended");
    let expected: Vec<Duration> = (0..TRIES.saturating_sub(1))
        .map(|tried| {
            let doubled = 1_u64.checked_shl(u32::try_from(tried).unwrap());
            Duration::from_millis(doubled.unwrap_or(u64::MAX)).min(MOST_PAUSE)
        })
        .collect();
    assert_eq!(expected.get(7), Some(&MOST_PAUSE), "the eighth reaches it");
    assert_eq!(*shards.pauses.lock(), expected, "a pause between tries");
    assert!(shards.replies.lock().is_empty(), "every try made");
}

#[test]
fn a_change_tries_again_on_the_new_value() {
    let committed = Reply::Applied(Outcome::Committed(Version::new(6)));
    let script = [held(None), conflict()]
        .into_iter()
        .chain([held(Some(b"1")), committed]);
    let shards = Scripted::new(script);
    let mut seen = Vec::new();
    let changed = Direct::new(&shards)
        .change(SpaceId::DEFAULT, b"k", |held| {
            seen.push(held.map(<[u8]>::to_vec));
            (Next::Delete, held.is_some())
        })
        .now_or_never()
        .expect("ready");
    assert_eq!(changed, Ok(true), "the second try's answer");
    assert_eq!(seen, [None, Some(b"1".to_vec())], "each value read");
}

#[test]
fn a_read_gives_up_after_its_tries_when_the_shard_keeps_splitting() {
    let shards = Scripted::new((0..TRIES).map(|_| misrouted()));
    let read = Direct::new(&shards)
        .get(SpaceId::DEFAULT, b"k")
        .now_or_never()
        .expect("ready");
    assert!(matches!(read, Err(Error::Misrouted(_))), "{read:?}");
    assert_eq!(shards.calls.lock().len(), TRIES, "every try");
}

#[test]
fn a_read_that_fails_otherwise_is_not_tried_again() {
    let shards = Scripted::default();
    let read = Direct::new(&shards)
        .get(SpaceId::DEFAULT, b"k")
        .now_or_never()
        .expect("ready");
    assert_eq!(read, Err(Error::Unanswered), "unanswered");
    assert_eq!(shards.calls.lock().len(), 1, "once");
}

#[test]
fn a_page_moves_on_from_a_split() {
    let shards = Scripted::new([begun(), misrouted(), begun(), Reply::Parcel(None)]);
    let page = Direct::new(&shards)
        .page(SpaceId::DEFAULT, b"")
        .now_or_never()
        .expect("ready")
        .expect("a page");
    assert_eq!(
        page.into_parts(),
        (Vec::new(), None),
        "nothing past the end"
    );
    assert_eq!(shards.pauses.lock().len(), 1, "one pause");
}

/// A parcel of `entries`, in key order, each lasting.
fn parcel(entries: &[(&str, &str)]) -> Parcel {
    let mut bytes = u64::try_from(entries.len())
        .unwrap_or(0)
        .to_le_bytes()
        .to_vec();
    for (key, value) in entries {
        put_bytes(&mut bytes, key.as_bytes()).expect("short");
        let stored = Stored::new(value.as_bytes(), Lifetime::Lasting).encode();
        put_bytes(&mut bytes, &stored).expect("short");
    }
    Parcel::decode(&mut Reader::new(&bytes)).expect("a parcel")
}

#[test]
fn a_page_holds_a_parcel_and_starts_the_next_past_its_last_key() {
    let shards = Scripted::new([
        begun(),
        Reply::Parcel(Some(parcel(&[("a", "1"), ("b", "2")]))),
    ]);
    let page = Direct::new(&shards)
        .page(SpaceId::DEFAULT, b"a")
        .now_or_never()
        .expect("ready")
        .expect("a page");
    let entries = vec![
        (b"a".to_vec(), b"1".to_vec()),
        (b"b".to_vec(), b"2".to_vec()),
    ];
    assert_eq!(
        page.into_parts(),
        (entries, Some(b"b\0".to_vec())),
        "after b"
    );
}

#[test]
fn a_page_is_read_where_its_keys_went_after_a_split() {
    let end = oleaph_storage::End::Before(b"m".to_vec());
    let left = Reply::Begun {
        shard: stretch(1, b"", end),
        at: Version::new(4),
    };
    let shards = Scripted {
        looks: Mutex::new([vec![shard()], vec![shard()]].into()),
        ..Scripted::new([left, begun(), Reply::Parcel(None)])
    };
    let page = Direct::new(&shards)
        .page(SpaceId::DEFAULT, b"n")
        .now_or_never()
        .expect("ready");
    assert_eq!(
        page.expect("a page").into_parts(),
        (Vec::new(), None),
        "again after the split"
    );
    assert_eq!(shards.looks.lock().len(), 1, "it learned the shards once");
    assert_eq!(shards.pauses.lock().len(), 1, "after one pause");
}

#[test]
fn keys_that_went_in_a_split_have_the_shards_learned_afresh() {
    let end = oleaph_storage::End::Before(b"m".to_vec());
    let left = Reply::Begun {
        shard: stretch(1, b"", end),
        at: Version::new(4),
    };
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        looks: Mutex::new([vec![shard()]].into()),
        ..Scripted::new([left])
    };
    let read = Direct::new(&shards)
        .versioned(SpaceId::DEFAULT, &[b"a".to_vec(), b"n".to_vec()])
        .now_or_never()
        .expect("ready");
    assert!(matches!(read, Err(Error::Misrouted(_))), "{read:?}");
    assert!(shards.looks.lock().is_empty(), "learned");
    assert_eq!(*shards.calls.lock(), [Call::Begin], "before any is read");
}

#[test]
fn keys_on_one_shard_are_read_in_one_call() {
    let shards = Scripted::new([Reply::Values(
        Version::new(1),
        vec![Some(b"1".to_vec()), None],
    )]);
    let keys = [b"a".to_vec(), b"b".to_vec()];
    let read = Direct::new(&shards)
        .get_all(SpaceId::DEFAULT, &keys)
        .now_or_never()
        .expect("ready");
    assert_eq!(read, Ok(vec![Some(b"1".to_vec()), None]), "both");
    assert_eq!(
        *shards.calls.lock(),
        [Call::Latest(keys.to_vec())],
        "one call"
    );
}

#[test]
fn keys_are_watched_at_the_version_their_leader_read_them_at() {
    let shards = Scripted::new([Reply::Values(Version::new(7), vec![None, None])]);
    let keys = [b"a".to_vec(), b"b".to_vec()];
    let watched = Direct::new(&shards)
        .watch(SpaceId::DEFAULT, &keys)
        .now_or_never()
        .expect("ready");
    assert_eq!(
        watched,
        Ok(Watched::new(ShardId::FIRST, Version::new(7), keys.clone())),
        "the version read"
    );
    assert_eq!(
        *shards.calls.lock(),
        [Call::Latest(keys.to_vec())],
        "one call"
    );
}

#[test]
fn a_wait_asks_the_leader_to_hold_it_until_the_keys_are_written() {
    let shards = Scripted::new([
        Reply::Misrouted(shard()),
        Reply::Values(Version::new(7), vec![Some(b"1".to_vec())]),
    ]);
    let keys = [b"a".to_vec()];
    let within = Duration::from_secs(2);
    let waited = Direct::new(&shards)
        .wait(SpaceId::DEFAULT, &keys, within)
        .now_or_never()
        .expect("ready");
    assert_eq!(waited, Ok(()), "a value came");
    let awaited = Call::Await {
        keys: keys.to_vec(),
        within,
    };
    assert_eq!(
        *shards.calls.lock(),
        [awaited.clone(), awaited],
        "asked again once it learned the shard anew"
    );
    assert_eq!(shards.pauses.lock().len(), 1, "after a pause");
    let scattered = Scripted {
        second: Some(b"m"),
        ..Scripted::default()
    };
    let both = [b"a".to_vec(), b"z".to_vec()];
    let refused = Direct::new(&scattered)
        .wait(SpaceId::DEFAULT, &both, within)
        .now_or_never()
        .expect("ready");
    assert_eq!(refused, Err(Error::Scattered), "keys on two shards");
}

#[test]
fn a_wait_on_a_byzantine_shard_looks_again_soon() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::default()
    };
    let waited = Direct::new(&shards)
        .wait(SpaceId::DEFAULT, &[b"a".to_vec()], Duration::from_secs(2))
        .now_or_never()
        .expect("ready");
    assert_eq!(waited, Ok(()), "it looks again");
    assert!(shards.calls.lock().is_empty(), "no leader holds it");
    assert_eq!(*shards.pauses.lock(), [super::LOOK_AGAIN], "a short pause");
    let shorter = Duration::from_millis(10);
    let again = Direct::new(&shards)
        .wait(SpaceId::DEFAULT, &[b"a".to_vec()], shorter)
        .now_or_never()
        .expect("ready");
    assert_eq!(again, Ok(()), "it looks again");
    assert_eq!(
        *shards.pauses.lock(),
        [super::LOOK_AGAIN, shorter],
        "no longer than asked"
    );
}

#[test]
fn keys_on_a_byzantine_shard_are_watched_at_the_version_begun() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([begun()])
    };
    let watched = Direct::new(&shards)
        .watch(SpaceId::DEFAULT, &[b"a".to_vec()])
        .now_or_never()
        .expect("ready");
    assert!(watched.is_ok(), "{watched:?}");
    assert_eq!(*shards.calls.lock(), [Call::Begin], "one call");
}

fn look(shards: &Scripted) -> Result<(Option<Vec<u8>>, Watched), Error> {
    Direct::new(shards)
        .look(SpaceId::DEFAULT, b"k")
        .now_or_never()
        .expect("ready")
}

#[test]
fn a_look_reads_a_key_and_watches_it_in_one_call() {
    let shards = Scripted::new([misrouted(), held(Some(b"1"))]);
    let watched = Watched::new(ShardId::FIRST, Version::new(4), [b"k".to_vec()]);
    assert_eq!(
        look(&shards),
        Ok((Some(b"1".to_vec()), watched)),
        "at the version read"
    );
    let latest = Call::Latest(vec![b"k".to_vec()]);
    assert_eq!(
        *shards.calls.lock(),
        [latest.clone(), latest],
        "one call, again once it learned the shard anew"
    );
    let empty = Scripted::new([Reply::Values(Version::new(4), Vec::new())]);
    assert!(
        matches!(look(&empty), Err(Error::Failed(_))),
        "a value for the key"
    );
}

#[test]
fn a_look_at_a_byzantine_shard_reads_at_the_version_begun() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([begun(), Reply::Value(Some(b"1".to_vec()))])
    };
    let watched = Watched::new(ShardId::FIRST, Version::new(4), [b"k".to_vec()]);
    assert_eq!(
        look(&shards),
        Ok((Some(b"1".to_vec()), watched)),
        "its value"
    );
    let get = Call::Get {
        at: Version::new(4),
        key: b"k".to_vec(),
    };
    assert_eq!(*shards.calls.lock(), [Call::Begin, get], "two calls");
}

#[test]
fn a_reply_without_a_value_for_each_key_is_refused() {
    let shards = Scripted::new([Reply::Values(Version::new(1), vec![None])]);
    let keys = [b"a".to_vec(), b"b".to_vec()];
    let read = Direct::new(&shards)
        .get_all(SpaceId::DEFAULT, &keys)
        .now_or_never()
        .expect("ready");
    assert!(matches!(read, Err(Error::Failed(_))), "{read:?}");
}

#[test]
fn keys_on_a_byzantine_shard_are_read_at_one_version() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([
            begun(),
            Reply::Value(Some(b"1".to_vec())),
            Reply::Value(None),
        ])
    };
    let read = Direct::new(&shards)
        .get_all(SpaceId::DEFAULT, &[b"a".to_vec(), b"b".to_vec()])
        .now_or_never()
        .expect("ready");
    assert_eq!(read, Ok(vec![Some(b"1".to_vec()), None]), "both");
    let at = Version::new(4);
    let get = |key: &[u8]| Call::Get {
        at,
        key: key.to_vec(),
    };
    assert_eq!(
        *shards.calls.lock(),
        [Call::Begin, get(b"a"), get(b"b")],
        "one begin"
    );
}

#[test]
fn a_byzantine_shard_is_read_in_one_round_as_a_member_proves() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([Reply::Values(Version::new(4), vec![Some(b"1".to_vec())])])
    };
    let read = Direct::new(&shards)
        .get(SpaceId::DEFAULT, b"a")
        .now_or_never()
        .expect("ready");
    assert_eq!(read, Ok(Some(b"1".to_vec())), "read");
    assert_eq!(
        *shards.calls.lock(),
        [Call::Latest(vec![b"a".to_vec()])],
        "one call"
    );
}

#[test]
fn a_key_alone_on_a_byzantine_shard_is_read_in_one_round() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([Reply::Values(Version::new(4), vec![None])])
    };
    let read = Direct::new(&shards)
        .get_all(SpaceId::DEFAULT, &[b"a".to_vec()])
        .now_or_never()
        .expect("ready");
    assert_eq!(read, Ok(vec![None]), "absent");
    assert_eq!(
        *shards.calls.lock(),
        [Call::Latest(vec![b"a".to_vec()])],
        "one call"
    );
}

#[test]
fn a_byzantine_shard_is_read_at_a_version_its_members_agree_on() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([
            Reply::Failed("no proof, nor members alike".to_owned()),
            begun(),
            Reply::Value(Some(b"1".to_vec())),
        ])
    };
    let read = Direct::new(&shards)
        .get(SpaceId::DEFAULT, b"a")
        .now_or_never()
        .expect("ready");
    assert_eq!(read, Ok(Some(b"1".to_vec())), "read");
    let get = Call::Get {
        at: Version::new(4),
        key: b"a".to_vec(),
    };
    assert_eq!(
        *shards.calls.lock(),
        [Call::Latest(vec![b"a".to_vec()]), Call::Begin, get],
        "the newest, else begin, then get"
    );
}

#[test]
fn a_cft_read_is_one_call() {
    let shards = Scripted::new([Reply::Values(Version::new(1), vec![Some(b"1".to_vec())])]);
    let read = Direct::new(&shards)
        .get(SpaceId::DEFAULT, b"a")
        .now_or_never()
        .expect("ready");
    assert_eq!(read, Ok(Some(b"1".to_vec())), "read");
    assert_eq!(
        *shards.calls.lock(),
        [Call::Latest(vec![b"a".to_vec()])],
        "latest"
    );
}

/// Shards whose space takes writes on the fast path: the replicas on
/// nodes 1 to 3, of which 2 and 3 give `answers`, and whose leader
/// answers from a script.
fn fast(answers: [Witnessed; 2], replies: impl IntoIterator<Item = Reply>) -> Scripted {
    let [second, third] = answers.map(Reply::Witnessed);
    let witnesses = BTreeMap::from([
        (NodeId::new(1), Reply::Witnessed(Witnessed::Declined)),
        (NodeId::new(2), second),
        (NodeId::new(3), third),
    ]);
    Scripted {
        witnesses: Some(witnesses),
        ..Scripted::new(replies)
    }
}

/// The leader's answer that it appended a write in term 3, among nodes 1
/// to 3, all of whose records it needs.
fn appended() -> Reply {
    Reply::Appended {
        term: 3,
        index: 8,
        voters: [1, 2, 3].into_iter().map(NodeId::new).collect(),
        needed: 3,
    }
}

fn accept(batch: &WriteBatch, wait: Wait) -> Call {
    Call::Accept {
        id: FastId::new(9, 1),
        given_up: GivenUp::default(),
        batch: batch.clone(),
        wait,
    }
}

fn store(shards: &Scripted, batch: WriteBatch) -> Result<(), Error> {
    Direct::new(shards)
        .store(SpaceId::DEFAULT, batch)
        .now_or_never()
        .expect("ready")
}

//= docs/architecture.md#consensus
//# a superquorum of the voters records a write as the leader appends it, and
//# the client has its answer after one round trip
#[test]
fn a_write_a_superquorum_recorded_in_the_leaders_term_is_done_in_one_round() {
    let recorded = Witnessed::Recorded(3);
    let shards = fast([recorded; 2], [appended()]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch.clone()), Ok(()));
    assert_eq!(
        *shards.calls.lock(),
        [accept(&batch, Wait::Appended)],
        "one call to the leader, besides the witnesses"
    );
    assert_eq!(*shards.finished.lock(), [Ended::Applied], "it applies");
}

#[test]
fn a_write_too_few_recorded_waits_until_it_applied() {
    for witnessed in [
        [Witnessed::Recorded(3), Witnessed::Declined],
        [Witnessed::Recorded(3), Witnessed::Recorded(2)],
    ] {
        let committed = Reply::Applied(Outcome::Committed(Version::new(5)));
        let shards = fast(witnessed, [appended(), committed]);
        let batch = WriteBatch::new().put("a", "1");
        assert_eq!(store(&shards, batch.clone()), Ok(()), "{witnessed:?}");
        assert_eq!(
            *shards.calls.lock(),
            [
                accept(&batch, Wait::Appended),
                accept(&batch, Wait::Applied)
            ],
            "asked again with the same id: {witnessed:?}"
        );
        assert!(shards.pauses.lock().is_empty(), "at once");
    }
}

#[test]
fn a_write_that_aborted_comes_again_with_the_same_id_after_a_pause() {
    let committed = Reply::Applied(Outcome::Committed(Version::new(5)));
    let shards = fast([Witnessed::Recorded(3); 2], [conflict(), committed]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch.clone()), Ok(()));
    assert_eq!(
        *shards.calls.lock(),
        [
            accept(&batch, Wait::Appended),
            accept(&batch, Wait::Applied)
        ]
    );
    assert_eq!(*shards.pauses.lock(), [Duration::from_millis(1)], "paused");
}

#[test]
fn a_write_that_did_not_fit_goes_as_any_write() {
    let committed = Reply::Applied(Outcome::Committed(Version::new(5)));
    let shards = fast([Witnessed::Recorded(3); 2], [misrouted(), committed]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch.clone()), Ok(()));
    assert_eq!(
        *shards.calls.lock(),
        [
            accept(&batch, Wait::Appended),
            Call::Propose(Command::Kv(batch))
        ]
    );
    assert_eq!(
        *shards.finished.lock(),
        [Ended::GaveUp],
        "not told it applied"
    );
}

#[test]
fn a_write_no_leader_settles_is_uncertain_after_its_tries() {
    let shards = fast([Witnessed::Recorded(3); 2], []);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch), Err(Error::Uncertain));
    assert_eq!(shards.calls.lock().len(), TRIES, "tried as often as any");
    assert_eq!(*shards.finished.lock(), [Ended::GaveUp], "given up on");
}

#[test]
fn a_write_that_fails_otherwise_says_so() {
    let ran = Reply::Applied(Outcome::Prepared(Stamp::new(
        Version::new(5),
        Deadline::ZERO,
    )));
    let shards = fast([Witnessed::Recorded(3); 2], [ran.clone()]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch), Err(Error::of(ran)));
    assert_eq!(*shards.finished.lock(), [Ended::Applied], "it applied so");
}

#[test]
fn a_write_whose_values_expire_or_that_the_space_keeps_otherwise_goes_as_any() {
    let committed = || Reply::Applied(Outcome::Committed(Version::new(5)));
    let expiring = WriteBatch::new().put_for("a", "1", Lifetime::Until(Deadline::from_millis(9)));
    let shards = fast([Witnessed::Recorded(3); 2], [committed()]);
    assert_eq!(store(&shards, expiring.clone()), Ok(()));
    assert_eq!(*shards.calls.lock(), [Call::Propose(Command::Kv(expiring))]);
    let slow = Scripted::new([committed()]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&slow, batch.clone()), Ok(()));
    assert_eq!(*slow.calls.lock(), [Call::Propose(Command::Kv(batch))]);
}

#[test]
fn a_write_withheld_never_applies_and_says_so() {
    let withheld = Reply::Applied(Outcome::Aborted(Abort::Withheld));
    let shards = fast([Witnessed::Recorded(3); 2], [withheld]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch), Err(Error::Refused(Abort::Withheld)));
    assert_eq!(shards.calls.lock().len(), 1, "asked once");
    assert_eq!(
        *shards.finished.lock(),
        [Ended::Applied],
        "the shard took what it named"
    );
}

#[test]
fn a_write_off_the_fast_path_follows_one_that_names_the_writes_given_up_on() {
    let committed = || Reply::Applied(Outcome::Committed(Version::new(5)));
    let expiring = WriteBatch::new().put_for("a", "1", Lifetime::Until(Deadline::from_millis(9)));
    let shards = Scripted {
        given_up: std::iter::once(4).collect::<GivenUp>(),
        ..fast([Witnessed::Recorded(3); 2], [committed(), committed()])
    };
    assert_eq!(store(&shards, expiring.clone()), Ok(()));
    let empty = Call::Accept {
        id: FastId::new(9, 1),
        given_up: std::iter::once(4).collect::<GivenUp>(),
        batch: WriteBatch::new(),
        wait: Wait::Applied,
    };
    assert_eq!(
        *shards.calls.lock(),
        [empty.clone(), Call::Propose(Command::Kv(expiring.clone()))]
    );
    assert_eq!(*shards.finished.lock(), [Ended::Applied], "they are held");
    let unsure = Scripted {
        given_up: std::iter::once(4).collect::<GivenUp>(),
        ..fast([Witnessed::Recorded(3); 2], [])
    };
    assert_eq!(store(&unsure, expiring), Err(Error::Unanswered));
    assert_eq!(*unsure.calls.lock(), [empty], "the write was not sent");
    assert_eq!(*unsure.finished.lock(), [Ended::GaveUp]);
}

fn board() -> Ranking {
    Ranking::new(
        oleaph_storage::Scores::new("z"),
        Ask::Window {
            low: std::ops::Bound::Unbounded,
            high: std::ops::Bound::Unbounded,
            first: Place::Ahead(0),
            last: Place::Behind(0),
            order: oleaph_storage::Order::Descending,
        },
    )
}

fn rank(shards: &Scripted) -> Result<Ranked, Error> {
    Direct::new(shards)
        .rank(SpaceId::DEFAULT, &board())
        .now_or_never()
        .expect("ready")
}

#[test]
fn a_ranking_on_a_cft_shard_is_one_call() {
    let shards = Scripted::new([Reply::Ranked(Ranked::Count(2))]);
    assert_eq!(rank(&shards), Ok(Ranked::Count(2)));
    assert_eq!(*shards.calls.lock(), [Call::LatestRanking(board())]);
    let again = Scripted::new([misrouted(), Reply::Ranked(Ranked::Window(Vec::new()))]);
    assert_eq!(
        rank(&again),
        Ok(Ranked::Window(Vec::new())),
        "after a split"
    );
    let failing = Scripted::new([Reply::Failed("no".to_owned())]);
    assert!(rank(&failing).is_err());
}

#[test]
fn a_ranking_on_a_byzantine_shard_counts_the_set_read_whole() {
    let set = oleaph_storage::Scores::new("z");
    let score = |value| oleaph_storage::Score::new(value).unwrap();
    let keys = [
        (b"z".to_vec(), b"2".to_vec()),
        (
            set.scored(b"a").key().to_vec(),
            score(1.0).encode().to_vec(),
        ),
        (
            set.scored(b"b").key().to_vec(),
            score(2.0).encode().to_vec(),
        ),
        (set.ranked(score(1.0), b"a"), Vec::new()),
        (set.ranked(score(2.0), b"b"), Vec::new()),
    ];
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([begun(), Reply::Entries(keys.into_iter().collect())])
    };
    assert_eq!(
        rank(&shards),
        Ok(Ranked::Window(vec![
            (b"b".to_vec(), score(2.0)),
            (b"a".to_vec(), score(1.0))
        ])),
        "the highest first"
    );
    let (start, end) = board().span();
    assert_eq!(
        *shards.calls.lock(),
        [
            Call::Begin,
            Call::Scan {
                at: Version::new(4),
                window: oleaph_storage::Span::new(start, oleaph_storage::End::Before(end))
                    .unwrap()
                    .into(),
            }
        ]
    );
    let refused = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([begun(), Reply::Failed("no".to_owned())])
    };
    assert!(rank(&refused).is_err(), "a failed scan fails it");
}

fn line() -> Indexing {
    Indexing::new(
        oleaph_storage::Members::new("l"),
        Place::Ahead(1),
        Place::Behind(0),
    )
}

fn index(shards: &Scripted) -> Result<Indexed, Error> {
    Direct::new(shards)
        .index(SpaceId::DEFAULT, &line())
        .now_or_never()
        .expect("ready")
}

#[test]
fn an_indexing_on_a_cft_shard_is_one_call() {
    let found = Indexed::Window {
        length: 2,
        values: vec![b"b".to_vec()],
    };
    let shards = Scripted::new([misrouted(), Reply::Indexed(found.clone())]);
    assert_eq!(index(&shards), Ok(found), "after a split");
    assert_eq!(
        *shards.calls.lock(),
        [Call::LatestIndexing(line()), Call::LatestIndexing(line())]
    );
    let failing = Scripted::new([Reply::Failed("no".to_owned())]);
    assert!(index(&failing).is_err());
    let splitting = Scripted::new(std::iter::repeat_n(misrouted(), TRIES + 1));
    assert!(index(&splitting).is_err(), "gives up");
}

#[test]
fn a_slice_is_one_call_to_a_cft_shard() {
    let (span, slicing) = (oleaph_storage::Span::FULL, Slicing::new(Place::Ahead(0), 1));
    let slice = |shards: &Scripted| {
        let slice = Direct::new(shards).slice(SpaceId::DEFAULT, &span, &slicing);
        slice.now_or_never().expect("ready")
    };
    let Ok(found) = slicing.read(
        &span,
        &mut BTreeMap::from([(b"k".to_vec(), (b"v".to_vec(), Lifetime::Lasting))]),
    );
    let shards = Scripted::new([misrouted(), Reply::Slice(found.clone())]);
    assert_eq!(slice(&shards), Ok(found), "after a split");
    assert_eq!(shards.calls.lock().len(), 2);
    let failing = Scripted::new([Reply::Failed("no".to_owned())]);
    assert!(slice(&failing).is_err());
    let splitting = Scripted::new(std::iter::repeat_n(misrouted(), TRIES + 1));
    assert!(slice(&splitting).is_err(), "gives up");
    let byzantine = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([])
    };
    assert!(slice(&byzantine).is_err(), "one member cannot vouch");
    assert!(byzantine.calls.lock().is_empty());
}

#[test]
fn an_indexing_on_a_byzantine_shard_counts_the_list_read_whole() {
    let list = oleaph_storage::Members::new("l");
    let keys = [
        (b"l".to_vec(), b"2".to_vec()),
        (list.member(&[1]).key().to_vec(), b"a".to_vec()),
        (list.member(&[2]).key().to_vec(), b"b".to_vec()),
    ];
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([begun(), Reply::Entries(keys.into_iter().collect())])
    };
    assert_eq!(
        index(&shards),
        Ok(Indexed::Window {
            length: 2,
            values: vec![b"b".to_vec()]
        })
    );
    let (start, end) = line().span();
    assert_eq!(
        *shards.calls.lock(),
        [
            Call::Begin,
            Call::Scan {
                at: Version::new(4),
                window: oleaph_storage::Span::new(start, oleaph_storage::End::Before(end))
                    .unwrap()
                    .into(),
            }
        ]
    );
    let refused = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([begun(), Reply::Failed("no".to_owned())])
    };
    assert!(index(&refused).is_err(), "a failed scan fails it");
}

/// Shard `id` of the default space, from `start` to `end`.
fn stretch(id: u64, start: &[u8], end: oleaph_storage::End) -> Shard {
    Shard::new(
        SpaceId::DEFAULT,
        ShardId::new(id),
        oleaph_storage::Span::new(start, end).unwrap(),
        Epoch::ZERO,
    )
}

fn hit(key: &str, score: u64) -> Hit {
    Hit::new(key.as_bytes().to_vec(), 0, key.to_owned(), score)
}

#[test]
fn a_search_asks_each_shard_and_keeps_the_best_of_all() {
    let mut shards = Scripted::new([
        Reply::Found(
            stretch(1, b"", oleaph_storage::End::Before(b"m".to_vec())),
            vec![hit("apple", 3), hit("kiwi", 1)],
        ),
        Reply::Found(
            stretch(2, b"m", oleaph_storage::End::Unbounded),
            vec![hit("tea", 2)],
        ),
    ]);
    shards.second = Some(b"m");
    let search = Search::new("tea", 2);
    let found = Direct::new(&shards)
        .search(SpaceId::DEFAULT, &search, Quality::Fast)
        .now_or_never()
        .unwrap();
    assert_eq!(found, Ok(vec![hit("apple", 3), hit("tea", 2)]));
    assert_eq!(
        *shards.calls.lock(),
        vec![Call::Search(search.clone()), Call::Search(search)],
        "one call a shard"
    );
}

/// Two shards: the first holds the keys before `c` and from `f` to `m`, the
/// second the others.
fn interleaved() -> ShardMap {
    let mut map = ShardMap::new();
    let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
    let halves = map.locate(b"").split(&split).unwrap();
    map.split(&halves).unwrap();
    let given = oleaph_storage::Span::new("c", oleaph_storage::End::Before(b"f".to_vec()));
    let handover = halves.left().hand_over(&given.unwrap(), halves.right());
    map.hand_over(&handover.unwrap()).unwrap();
    map
}

#[test]
fn a_search_asks_a_shard_with_several_spans_once() {
    let map = interleaved();
    let [one, two] = [1, 2].map(|id| map.get(ShardId::new(id)).unwrap().clone());
    let shards = Scripted {
        map: Some(map),
        ..Scripted::new([
            Reply::Found(one, vec![hit("apple", 3)]),
            Reply::Found(two, vec![hit("dill", 1), hit("tea", 2)]),
        ])
    };
    let found = Direct::new(&shards)
        .search(SpaceId::DEFAULT, &Search::new("tea", 3), Quality::Fast)
        .now_or_never()
        .unwrap();
    let best = vec![hit("apple", 3), hit("tea", 2), hit("dill", 1)];
    assert_eq!(found, Ok(best));
    assert_eq!(shards.calls.lock().len(), 2, "one call a shard");
}

#[test]
fn a_page_ends_where_the_keys_of_another_shard_start() {
    let map = interleaved();
    let begun = Reply::Begun {
        shard: map.locate(b"").clone(),
        at: Version::new(1),
    };
    let shards = Scripted {
        map: Some(map),
        ..Scripted::new([begun, Reply::Parcel(None)])
    };
    let page = Direct::new(&shards)
        .page(SpaceId::DEFAULT, b"a")
        .now_or_never()
        .unwrap()
        .unwrap();
    assert_eq!(page.into_parts(), (Vec::new(), Some(b"c".to_vec())));
    let last = shards.calls.lock().pop();
    let span = oleaph_storage::Span::new("a", oleaph_storage::End::Before(b"c".to_vec()));
    assert!(
        matches!(&last, Some(Call::Parcel { span: read, .. }) if Some(read) == span.as_ref()),
        "only what it holds there: {last:?}"
    );
}

#[test]
fn a_search_a_shard_cannot_answer_fails() {
    let shards = Scripted::new([Reply::NoReplica]);
    let found = Direct::new(&shards)
        .search(SpaceId::DEFAULT, &Search::new("tea", 2), Quality::Fast)
        .now_or_never()
        .unwrap();
    assert!(found.is_err(), "{found:?}");
    // A shard whose span ends where the search went on from would loop.
    let mut stuck = Scripted::new([
        Reply::Found(
            stretch(1, b"", oleaph_storage::End::Before(b"m".to_vec())),
            Vec::new(),
        ),
        Reply::Found(
            stretch(1, b"a", oleaph_storage::End::Before(b"m".to_vec())),
            Vec::new(),
        ),
    ]);
    stuck.second = Some(b"m");
    let looped = Direct::new(&stuck)
        .search(SpaceId::DEFAULT, &Search::new("tea", 2), Quality::Fast)
        .now_or_never()
        .unwrap();
    assert!(matches!(looped, Err(Error::Misrouted(_))), "{looped:?}");
}

#[test]
fn a_question_no_procedure_answers_is_answered_with_the_passages_a_search_finds() {
    let shards = Scripted::new([
        Reply::Routed(Routed::Abstained),
        Reply::Found(
            stretch(1, b"", oleaph_storage::End::Unbounded),
            vec![hit("tea", 2)],
        ),
    ]);
    let answered = Direct::new(&shards)
        .ask(SpaceId::DEFAULT, "how is tea made?", Quality::Declared)
        .now_or_never()
        .unwrap();
    assert_eq!(answered, Ok(Answered::Passages(vec![hit("tea", 2)])));
    assert_eq!(
        *shards.calls.lock(),
        vec![
            Call::Route("how is tea made?".to_owned()),
            Call::Search(Search::new("how is tea made?", ASKED_PASSAGES))
        ],
        "a route, then a search of the question"
    );
}

/// The call of the notes app's `about` a question was routed to.
fn about_tea() -> Chosen {
    Chosen::new(
        "notes".parse().unwrap(),
        "about".to_owned(),
        vec![b"note/".to_vec()],
        vec![b"tea".to_vec()],
    )
}

#[test]
fn a_question_a_procedure_answers_is_answered_with_its_reply() {
    let shards = Scripted::new([
        Reply::Routed(Routed::Call(about_tea())),
        Reply::Applied(Outcome::Called {
            at: Stamp::new(Version::new(5), Deadline::ZERO),
            reply: Interpreted::Replied(b"green".to_vec()),
        }),
    ]);
    let answered = Direct::new(&shards)
        .ask(
            SpaceId::DEFAULT,
            "what did I note about tea?",
            Quality::Declared,
        )
        .now_or_never()
        .unwrap();
    assert_eq!(
        answered,
        Ok(Answered::Called(
            about_tea(),
            Interpreted::Replied(b"green".to_vec())
        ))
    );
    let calls = shards.calls.lock().clone();
    assert_eq!(
        calls,
        vec![
            Call::Route("what did I note about tea?".to_owned()),
            Call::Propose(Command::Call(about_tea().call()))
        ],
        "a route, then the call as any call of the app"
    );
    let Some(Call::Propose(Command::Call(call))) = calls.get(1) else {
        panic!("a call");
    };
    assert_eq!(call.access(), oleaph_storage::Access::Read, "it only reads");
}

#[test]
fn a_question_that_leaves_out_an_argument_asks_for_it() {
    let asking = Asking::new(
        "notes".parse().unwrap(),
        "about".to_owned(),
        vec!["topic".to_owned()],
    );
    let shards = Scripted::new([Reply::Routed(Routed::NeedsInput(asking.clone()))]);
    let answered = Direct::new(&shards)
        .ask(SpaceId::DEFAULT, "what did I note?", Quality::Declared)
        .now_or_never()
        .unwrap();
    assert_eq!(answered, Ok(Answered::NeedsInput(asking)));
    assert_eq!(shards.calls.lock().len(), 1, "no call, no search");
}

#[test]
fn a_question_a_node_cannot_route_fails() {
    let shards = Scripted::new([Reply::NoReplica]);
    let answered = Direct::new(&shards)
        .ask(SpaceId::DEFAULT, "how is tea made?", Quality::Declared)
        .now_or_never()
        .unwrap();
    assert!(answered.is_err(), "{answered:?}");
}

#[test]
fn a_byzantine_fault_tolerant_space_answers_a_question_with_a_search() {
    let mut shards = Scripted::new([Reply::Found(
        stretch(1, b"", oleaph_storage::End::Unbounded),
        vec![hit("tea", 2)],
    )]);
    shards.assurance = Some(Assurance::Bft);
    let answered = Direct::new(&shards)
        .ask(SpaceId::DEFAULT, "how is tea made?", Quality::Fast)
        .now_or_never()
        .unwrap();
    assert_eq!(answered, Ok(Answered::Passages(vec![hit("tea", 2)])));
    assert_eq!(
        *shards.calls.lock(),
        vec![Call::Search(Search::new(
            "how is tea made?",
            ASKED_PASSAGES
        ))],
        "no route: its shards run no procedures"
    );
}

/// What a search found for "tea" across two shards: three passages.
fn found_on_two() -> Scripted {
    let mut shards = Scripted::new([
        Reply::Found(
            stretch(1, b"", oleaph_storage::End::Before(b"m".to_vec())),
            vec![hit("apple", 3), hit("kiwi", 1)],
        ),
        Reply::Found(
            stretch(2, b"m", oleaph_storage::End::Unbounded),
            vec![hit("tea", 2)],
        ),
    ]);
    shards.second = Some(b"m");
    shards
}

#[test]
fn a_judged_search_has_a_judge_order_the_best_of_every_shard_together() {
    let mut shards = found_on_two();
    // The judge likes the kiwi best, then the tea.
    shards.judge = Some(vec![
        crate::Placed::new(2, 30),
        crate::Placed::new(1, 20),
        crate::Placed::new(0, 10),
    ]);
    let found = Direct::new(&shards)
        .search(SpaceId::DEFAULT, &Search::new("tea", 2), Quality::Judged)
        .now_or_never()
        .unwrap()
        .unwrap();
    let keys: Vec<&[u8]> = found.iter().map(Hit::key).collect();
    assert_eq!(
        keys,
        [&b"kiwi"[..], b"tea"],
        "as the judge placed them, the most asked for"
    );
    assert_eq!(found[0].score(), 30, "the judge's score");
    let candidates = Search::new("tea", crate::MOST_JUDGED);
    assert_eq!(
        *shards.calls.lock(),
        vec![Call::Search(candidates.clone()), Call::Search(candidates)],
        "each shard for the candidates a judge reads"
    );
    let judged = shards.judged.lock().clone();
    assert_eq!(judged.len(), 1, "one judging for every shard");
    assert_eq!(judged[0].question(), "tea");
    assert_eq!(judged[0].passages(), ["apple", "tea", "kiwi"], "best first");
}

#[test]
fn a_search_is_ranked_as_its_space_declares_unless_asked() {
    let placed = vec![crate::Placed::new(2, 30)];
    let mut judged = found_on_two();
    judged.searchable = Some(oleaph_storage::Searchable::Judged);
    judged.judge = Some(placed.clone());
    // Shared, as a client is: the declared ranking passes through.
    let judged = std::sync::Arc::new(judged);
    let as_declared = Direct::new(&judged)
        .search(SpaceId::DEFAULT, &Search::new("tea", 1), Quality::Declared)
        .now_or_never()
        .unwrap();
    assert_eq!(as_declared.unwrap()[0].key(), b"kiwi", "judged as declared");
    let mut fast = found_on_two();
    fast.searchable = Some(oleaph_storage::Searchable::Judged);
    fast.judge = Some(placed);
    let asked = Direct::new(&fast)
        .search(SpaceId::DEFAULT, &Search::new("tea", 1), Quality::Fast)
        .now_or_never()
        .unwrap();
    assert_eq!(asked.unwrap()[0].key(), b"apple", "fast when asked");
    assert!(fast.judged.lock().is_empty());
    let mut text = found_on_two();
    text.searchable = Some(oleaph_storage::Searchable::Text);
    let as_text = Direct::new(&text)
        .search(SpaceId::DEFAULT, &Search::new("tea", 1), Quality::Declared)
        .now_or_never()
        .unwrap();
    assert_eq!(as_text.unwrap()[0].key(), b"apple", "fast as declared");
}

#[test]
fn a_reranked_search_has_each_shard_rank_deeper() {
    let deep = Search::new("tea", 1).at(Depth::Reranked);
    let cases = [
        (Quality::Reranked, oleaph_storage::Searchable::Text, &deep),
        (
            Quality::Declared,
            oleaph_storage::Searchable::Reranked,
            &deep,
        ),
        (
            Quality::Fast,
            oleaph_storage::Searchable::Reranked,
            &Search::new("tea", 1),
        ),
    ];
    for (quality, declared, asked) in cases {
        let mut shards = found_on_two();
        shards.searchable = Some(declared);
        let found = Direct::new(&shards)
            .search(SpaceId::DEFAULT, &Search::new("tea", 1), quality)
            .now_or_never()
            .unwrap();
        assert_eq!(found.unwrap()[0].key(), b"apple", "the best of all");
        let call = Call::Search(asked.clone());
        assert_eq!(
            *shards.calls.lock(),
            vec![call.clone(), call],
            "{quality:?}"
        );
        assert!(shards.judged.lock().is_empty(), "no judge");
    }
}

#[test]
fn a_judged_search_with_no_judge_fails_and_with_nothing_found_asks_none() {
    let shards = found_on_two();
    let unjudged = Direct::new(&shards)
        .search(SpaceId::DEFAULT, &Search::new("tea", 2), Quality::Judged)
        .now_or_never()
        .unwrap();
    assert!(matches!(unjudged, Err(Error::Unjudged)), "{unjudged:?}");
    let mut empty = Scripted::new([Reply::Found(
        stretch(1, b"", oleaph_storage::End::Unbounded),
        Vec::new(),
    )]);
    empty.judge = Some(Vec::new());
    let nothing = Direct::new(&empty)
        .search(SpaceId::DEFAULT, &Search::new("tea", 2), Quality::Judged)
        .now_or_never()
        .unwrap();
    assert!(matches!(nothing.as_deref(), Ok([])), "{nothing:?}");
    assert!(empty.judged.lock().is_empty(), "nothing to judge");
}

/// The notes app's `about`, which reads the notes about a topic in a
/// year, both required, as its card says.
fn notes_about() -> Procedure {
    let parameter = |name: &str, kind| {
        oleaph_storage::Parameter::new(
            name.to_owned(),
            String::new(),
            kind,
            oleaph_storage::Need::Required,
        )
    };
    let card = oleaph_storage::Card::new(
        "about".to_owned(),
        "Notes about a topic".to_owned(),
        oleaph_storage::Access::Read,
        vec![b"note/".to_vec()],
    )
    .taking(vec![
        parameter("topic", oleaph_storage::Kind::Text),
        parameter("year", oleaph_storage::Kind::Integer),
    ]);
    Procedure::new("notes".parse().unwrap(), card)
}

#[test]
fn the_procedures_are_those_the_first_shard_s_node_lists() {
    let shards = Scripted::new([Reply::Procedures(vec![notes_about()])]);
    let listed = Direct::new(&shards)
        .procedures(SpaceId::DEFAULT)
        .now_or_never()
        .unwrap();
    assert_eq!(listed, Ok(vec![notes_about()]));
    assert_eq!(*shards.calls.lock(), vec![Call::Procedures]);
    let wrong = Scripted::new([Reply::NoReplica]);
    let failed = Direct::new(&wrong)
        .procedures(SpaceId::DEFAULT)
        .now_or_never()
        .unwrap();
    assert!(failed.is_err(), "{failed:?}");
}

#[test]
fn a_byzantine_space_lists_no_procedures() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([Reply::Procedures(vec![notes_about()])])
    };
    let listed = Direct::new(&shards)
        .procedures(SpaceId::DEFAULT)
        .now_or_never()
        .unwrap();
    assert_eq!(listed, Ok(Vec::new()));
    assert!(shards.calls.lock().is_empty(), "nothing asked");
}

/// Arguments by name.
fn given(arguments: &[(&str, &str)]) -> BTreeMap<String, String> {
    arguments
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn a_procedure_is_invoked_with_its_arguments_by_name() {
    let shards = Scripted::new([
        Reply::Procedures(vec![notes_about()]),
        Reply::Applied(Outcome::Called {
            at: Stamp::new(Version::new(5), Deadline::ZERO),
            reply: Interpreted::Replied(b"green".to_vec()),
        }),
    ]);
    let answered = Direct::new(&shards)
        .invoke(
            SpaceId::DEFAULT,
            &"notes".parse().unwrap(),
            "about",
            &given(&[("year", " 2026 "), ("topic", "tea")]),
        )
        .now_or_never()
        .unwrap();
    let chosen = Chosen::new(
        "notes".parse().unwrap(),
        "about".to_owned(),
        vec![b"note/".to_vec()],
        vec![b"tea".to_vec(), b"2026".to_vec()],
    );
    assert_eq!(
        answered,
        Ok(Answered::Called(
            chosen.clone(),
            Interpreted::Replied(b"green".to_vec())
        ))
    );
    assert_eq!(
        *shards.calls.lock(),
        vec![
            Call::Procedures,
            Call::Propose(Command::Call(chosen.call()))
        ]
    );
}

#[test]
fn an_argument_left_out_or_misspelled_is_asked_for() {
    let shards = Scripted::new([Reply::Procedures(vec![notes_about()])]);
    let answered = Direct::new(&shards)
        .invoke(
            SpaceId::DEFAULT,
            &"notes".parse().unwrap(),
            "about",
            &given(&[("year", "last year")]),
        )
        .now_or_never()
        .unwrap();
    let asking = Asking::new(
        "notes".parse().unwrap(),
        "about".to_owned(),
        vec!["topic".to_owned(), "year".to_owned()],
    );
    assert_eq!(answered, Ok(Answered::NeedsInput(asking)));
    assert_eq!(shards.calls.lock().len(), 1, "no call");
}

#[test]
fn a_procedure_the_space_lacks_is_not_invoked() {
    for (app, procedure) in [("notes", "below"), ("other", "about")] {
        let shards = Scripted::new([Reply::Procedures(vec![notes_about()])]);
        let invoked = Direct::new(&shards)
            .invoke(
                SpaceId::DEFAULT,
                &app.parse().unwrap(),
                procedure,
                &given(&[("topic", "tea"), ("year", "2026")]),
            )
            .now_or_never()
            .unwrap();
        assert!(
            matches!(invoked, Err(Error::Failed(_))),
            "{app}/{procedure}: {invoked:?}"
        );
    }
}

#[test]
fn shards_that_do_not_say_know_no_keepers() {
    let shards = Scripted::default();
    assert_eq!(shards.nodes(), BTreeSet::new());
    assert_eq!(shards.layouts().now(), None);
}
