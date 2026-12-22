//! What `Direct` sends for each command, against shards that answer from
//! a script, and how it gives up.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_codec::{Reader, put_bytes};
use oleaph_consensus::{FastId, GivenUp, NodeId, Wait, Witnessed};
use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::Stamp;
use oleaph_storage::{
    Abort, Answer, Command, Deadline, Failure, Interpreted, Lifetime, Outcome, Parcel, Primary,
    Script, Stored, TxnId, Unsettled, Version, WriteBatch,
};
use parking_lot::Mutex;

use super::{Direct, MOST_PAUSE, Next, TRIES};
use crate::remote::{
    ASKED_PASSAGES, Answered, Ask, Asking, Call, Chosen, Hit, Indexed, Indexing, Order, Place,
    Procedure, Quality, Ranked, Ranking, Reply, Routed, Search,
};
use crate::shards::{Ended, Error, Shards, Witnesses};

/// One shard of the default namespace, whose leader answers each call
/// with the next reply of a script, and nothing once it runs out.
#[derive(Default)]
struct Scripted {
    assurance: Option<Assurance>,
    /// Where a second shard starts, if there is one.
    second: Option<&'static [u8]>,
    replies: Mutex<VecDeque<Reply>>,
    calls: Mutex<Vec<Call>>,
    pauses: Mutex<Vec<Duration>>,
    /// What each replica answers a write on the fast path as a witness,
    /// when the namespace takes them.
    witnesses: Option<BTreeMap<NodeId, Reply>>,
    /// How each write on the fast path ended.
    finished: Mutex<Vec<Ended>>,
    /// The writes on the fast path each next one names as given up on.
    given_up: GivenUp,
    /// How the namespace is searchable, if this client knows.
    searchable: Option<oleaph_storage::Searchable>,
    /// How a judge places the passages it is asked to, if one runs.
    judge: Option<Vec<crate::Placed>>,
    /// What judges were asked to order.
    judged: Mutex<Vec<crate::Judging>>,
    /// The version of each app installed, and the fuel of a call.
    installed: Option<(oleaph_storage::Digest, oleaph_storage::Fuel)>,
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
    fn locate(&self, _namespace: NamespaceId, key: &[u8]) -> Option<ShardId> {
        match self.second {
            Some(start) if key >= start => Some(ShardId::new(2)),
            Some(_) | None => Some(ShardId::FIRST),
        }
    }

    fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
        Some(self.assurance.unwrap_or(Assurance::Cft))
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, _shard: ShardId, call: Call) -> Option<Reply> {
        self.calls.lock().push(call);
        self.replies.lock().pop_front()
    }

    fn now(&self) -> Deadline {
        Deadline::new(100)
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

    async fn call_on(&self, _shard: ShardId, node: NodeId, _call: Call) -> Option<Reply> {
        self.witnesses.as_ref()?.get(&node).cloned()
    }

    fn finished(&self, _write: &Witnesses, end: Ended) {
        self.finished.lock().push(end);
    }

    fn searchable(&self, _namespace: NamespaceId) -> Option<oleaph_storage::Searchable> {
        self.searchable
    }

    fn installed(
        &self,
        _namespace: NamespaceId,
        _app: &oleaph_storage::AppName,
    ) -> Option<(oleaph_storage::Digest, oleaph_storage::Fuel)> {
        self.installed
    }

    async fn judge(&self, judging: &crate::Judging) -> Option<Vec<crate::Placed>> {
        self.judged.lock().push(judging.clone());
        self.judge.clone()
    }
}

fn shard() -> Shard {
    Shard::whole(NamespaceId::DEFAULT, ShardId::FIRST)
}

fn begun() -> Reply {
    Reply::Begun {
        shard: shard(),
        at: Version::new(4),
    }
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
        .write(NamespaceId::DEFAULT, batch.clone())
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
        .run(NamespaceId::DEFAULT, script)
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

fn script_call() -> oleaph_storage::Call {
    oleaph_storage::Call::new(
        oleaph_storage::Digest::of(b"return 1"),
        vec![b"k".to_vec()],
        Vec::new(),
    )
}

fn run_call(shards: &Scripted) -> Result<Interpreted, Error> {
    Direct::new(shards)
        .run_call(NamespaceId::DEFAULT, &script_call())
        .now_or_never()
        .expect("ready")
}

#[test]
fn a_call_is_one_command_and_gives_its_reply() {
    let shards = Scripted::new([Reply::Applied(Outcome::Called {
        at: Version::new(5),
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
        oleaph_storage::Digest::of(b"component"),
        b"p".to_vec(),
        vec![b"a".to_vec(), b"x".to_vec()],
        Vec::new(),
    );
    assert_eq!(procedure.home(), b"a".to_vec(), "its first prefix");
    let halves = shard()
        .split(&oleaph_shard::Split::new(
            b"m".to_vec(),
            ShardId::new(2),
            shard().epoch(),
        ))
        .expect("splits");
    let shards = Scripted::new([Reply::Misrouted(halves.left().clone())]);
    let ran = Direct::new(&shards)
        .run_call(NamespaceId::DEFAULT, &procedure)
        .now_or_never()
        .expect("ready");
    assert!(matches!(ran, Err(Error::Failed(_))), "{ran:?}");
    assert_eq!(shards.calls.lock().len(), 1, "not tried again");
}

#[test]
fn a_procedure_misrouted_to_a_shard_that_does_not_hold_it_is_tried_again() {
    let procedure = oleaph_storage::Call::procedure(
        oleaph_storage::Digest::of(b"component"),
        b"p".to_vec(),
        vec![b"a".to_vec()],
        Vec::new(),
    );
    let halves = shard()
        .split(&oleaph_shard::Split::new(
            b"m".to_vec(),
            ShardId::new(2),
            shard().epoch(),
        ))
        .expect("splits");
    let shards = Scripted::new([
        Reply::Misrouted(halves.right().clone()),
        Reply::Applied(Outcome::Called {
            at: Version::new(5),
            reply: Interpreted::Replied(b"ok".to_vec()),
        }),
    ]);
    let ran = Direct::new(&shards)
        .run_call(NamespaceId::DEFAULT, &procedure)
        .now_or_never()
        .expect("ready");
    assert_eq!(ran, Ok(Interpreted::Replied(b"ok".to_vec())));
    assert_eq!(shards.calls.lock().len(), 2, "tried again");
}

/// Writes `app/shop/a` and `z`, which lie on two shards, and replies `ok`.
struct Writing;

impl oleaph_storage::Interpret for Writing {
    fn interpret(
        &self,
        _body: oleaph_storage::Body<'_>,
        _call: &oleaph_storage::Call,
        session: &mut oleaph_storage::Calling<'_, '_>,
    ) -> Interpreted {
        session.write(
            WriteBatch::new()
                .put(b"app/shop/a".to_vec(), b"1".to_vec())
                .put(b"z".to_vec(), b"1".to_vec()),
        );
        Interpreted::Replied(b"ok".to_vec())
    }

    fn register(&self, _code: &[u8]) -> Result<oleaph_storage::Library, String> {
        Err("no libraries".to_owned())
    }
}

/// The body of the app "shop" at its first version, for every digest
/// asked.
struct Shop;

impl oleaph_storage::Modules for Shop {
    fn fetch(&self, _digest: oleaph_storage::Digest) -> Option<std::sync::Arc<[u8]>> {
        Some(std::sync::Arc::from(&b"shop 1"[..]))
    }
}

#[test]
fn a_call_of_an_app_whose_keys_lie_on_two_shards_runs_across_them() {
    let _given = oleaph_storage::interpret_with(
        oleaph_storage::Language::Wasm,
        std::sync::Arc::new(Writing),
    );
    let _fetched = oleaph_storage::fetch_modules_with(std::sync::Arc::new(Shop));
    let app: oleaph_storage::AppName = "shop".parse().unwrap();
    let call = oleaph_storage::Call::app(app, b"p".to_vec(), Vec::new(), Vec::new())
        .with_shared(vec![b"z".to_vec()]);
    let halves = shard()
        .split(&oleaph_shard::Split::new(
            b"m".to_vec(),
            ShardId::new(2),
            shard().epoch(),
        ))
        .expect("splits");
    let run = |shards: &Scripted| {
        Direct::new(shards)
            .run_call(NamespaceId::DEFAULT, &call)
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
            Deadline::new(0),
        )))
    };
    let committed = || {
        Reply::Applied(Outcome::Decided(Stamp::new(
            Version::new(6),
            Deadline::new(1),
        )))
    };
    let shards = Scripted {
        second: Some(b"m"),
        installed: Some((
            oleaph_storage::Digest::of(b"shop 1"),
            oleaph_storage::Fuel::DEFAULT,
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
                Some(prepare.part().writer().cloned())
            } else {
                None
            }
        })
        .collect();
    let by = Some((
        "shop".parse().unwrap(),
        oleaph_storage::Digest::of(b"shop 1"),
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
fn a_call_on_a_byzantine_namespace_is_refused_unsent() {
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
        primary: Primary::new(NamespaceId::DEFAULT, "k"),
        deadline: Deadline::new(1_000),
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
        .write(NamespaceId::DEFAULT, WriteBatch::new().put("k", "v"))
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
        .write(NamespaceId::DEFAULT, WriteBatch::new())
        .now_or_never()
        .expect("ready");
    assert!(matches!(written, Err(Error::Failed(_))), "{written:?}");
    assert!(shards.calls.lock().is_empty(), "nothing sent");
}

#[test]
fn a_change_gives_up_after_its_tries_with_doubling_pauses_up_to_the_most() {
    let script = (0..TRIES).flat_map(|_| [begun(), Reply::Value(None), conflict()]);
    let shards = Scripted::new(script);
    let changed = Direct::new(&shards)
        .change(NamespaceId::DEFAULT, b"k", |_| {
            (Next::Put(b"v".to_vec()), ())
        })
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
    let script = [begun(), Reply::Value(None), conflict()]
        .into_iter()
        .chain([begun(), Reply::Value(Some(b"1".to_vec())), committed]);
    let shards = Scripted::new(script);
    let mut seen = Vec::new();
    let changed = Direct::new(&shards)
        .change(NamespaceId::DEFAULT, b"k", |held| {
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
        .get(NamespaceId::DEFAULT, b"k")
        .now_or_never()
        .expect("ready");
    assert!(matches!(read, Err(Error::Misrouted(_))), "{read:?}");
    assert_eq!(shards.calls.lock().len(), TRIES, "every try");
}

#[test]
fn a_read_that_fails_otherwise_is_not_tried_again() {
    let shards = Scripted::default();
    let read = Direct::new(&shards)
        .get(NamespaceId::DEFAULT, b"k")
        .now_or_never()
        .expect("ready");
    assert_eq!(read, Err(Error::Unanswered), "unanswered");
    assert_eq!(shards.calls.lock().len(), 1, "once");
}

#[test]
fn a_page_moves_on_from_a_split() {
    let shards = Scripted::new([begun(), misrouted(), begun(), Reply::Parcel(None)]);
    let page = Direct::new(&shards)
        .page(NamespaceId::DEFAULT, b"")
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
        .page(NamespaceId::DEFAULT, b"a")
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
fn keys_on_one_shard_are_read_in_one_call() {
    let shards = Scripted::new([Reply::Values(
        Version::new(1),
        vec![Some(b"1".to_vec()), None],
    )]);
    let keys = [b"a".to_vec(), b"b".to_vec()];
    let read = Direct::new(&shards)
        .get_all(NamespaceId::DEFAULT, &keys)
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
        .watch(NamespaceId::DEFAULT, &keys)
        .now_or_never()
        .expect("ready");
    assert_eq!(watched, Ok(Version::new(7)), "the version read");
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
        .wait(NamespaceId::DEFAULT, &keys, within)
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
        .wait(NamespaceId::DEFAULT, &both, within)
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
        .wait(
            NamespaceId::DEFAULT,
            &[b"a".to_vec()],
            Duration::from_secs(2),
        )
        .now_or_never()
        .expect("ready");
    assert_eq!(waited, Ok(()), "it looks again");
    assert!(shards.calls.lock().is_empty(), "no leader holds it");
    assert_eq!(*shards.pauses.lock(), [super::LOOK_AGAIN], "a short pause");
    let shorter = Duration::from_millis(10);
    let again = Direct::new(&shards)
        .wait(NamespaceId::DEFAULT, &[b"a".to_vec()], shorter)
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
        .watch(NamespaceId::DEFAULT, &[b"a".to_vec()])
        .now_or_never()
        .expect("ready");
    assert!(watched.is_ok(), "{watched:?}");
    assert_eq!(*shards.calls.lock(), [Call::Begin], "one call");
}

#[test]
fn a_reply_without_a_value_for_each_key_is_refused() {
    let shards = Scripted::new([Reply::Values(Version::new(1), vec![None])]);
    let keys = [b"a".to_vec(), b"b".to_vec()];
    let read = Direct::new(&shards)
        .get_all(NamespaceId::DEFAULT, &keys)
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
        .get_all(NamespaceId::DEFAULT, &[b"a".to_vec(), b"b".to_vec()])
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
        .get(NamespaceId::DEFAULT, b"a")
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
        .get_all(NamespaceId::DEFAULT, &[b"a".to_vec()])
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
        .get(NamespaceId::DEFAULT, b"a")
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
        .get(NamespaceId::DEFAULT, b"a")
        .now_or_never()
        .expect("ready");
    assert_eq!(read, Ok(Some(b"1".to_vec())), "read");
    assert_eq!(
        *shards.calls.lock(),
        [Call::Latest(vec![b"a".to_vec()])],
        "latest"
    );
}

/// Shards whose namespace takes writes on the fast path: the replicas on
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
        .store(NamespaceId::DEFAULT, batch)
        .now_or_never()
        .expect("ready")
}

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
        Deadline::new(0),
    )));
    let shards = fast([Witnessed::Recorded(3); 2], [ran.clone()]);
    let batch = WriteBatch::new().put("a", "1");
    assert_eq!(store(&shards, batch), Err(Error::of(ran)));
    assert_eq!(*shards.finished.lock(), [Ended::Applied], "it applied so");
}

#[test]
fn a_write_whose_values_expire_or_that_the_namespace_keeps_otherwise_goes_as_any() {
    let committed = || Reply::Applied(Outcome::Committed(Version::new(5)));
    let expiring = WriteBatch::new().put_for("a", "1", Lifetime::Until(Deadline::new(9)));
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
    let expiring = WriteBatch::new().put_for("a", "1", Lifetime::Until(Deadline::new(9)));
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

fn members() -> oleaph_storage::Span {
    oleaph_storage::Span::new("f:", oleaph_storage::End::Before(b"f;".to_vec())).unwrap()
}

fn range(shards: &Scripted) -> Result<Vec<oleaph_storage::KeyValue>, Error> {
    Direct::new(shards)
        .range(NamespaceId::DEFAULT, &members())
        .now_or_never()
        .expect("ready")
}

#[test]
fn a_range_on_a_cft_shard_is_one_call() {
    let entries = vec![(b"f:a".to_vec(), b"1".to_vec())];
    let shards = Scripted::new([Reply::Entries(entries.clone())]);
    assert_eq!(range(&shards), Ok(entries));
    assert_eq!(*shards.calls.lock(), [Call::LatestRange(members())]);
}

#[test]
fn a_range_on_a_byzantine_shard_is_read_at_the_version_begun() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([begun(), Reply::Entries(Vec::new())])
    };
    assert_eq!(range(&shards), Ok(Vec::new()));
    assert_eq!(
        *shards.calls.lock(),
        [
            Call::Begin,
            Call::Scan {
                at: Version::new(4),
                span: members(),
            }
        ]
    );
}

fn board() -> Ranking {
    Ranking::new(
        oleaph_storage::Scores::new("z"),
        Ask::Window {
            low: std::ops::Bound::Unbounded,
            high: std::ops::Bound::Unbounded,
            first: Place::Ahead(0),
            last: Place::Behind(0),
            order: Order::Falling,
        },
    )
}

fn rank(shards: &Scripted) -> Result<Ranked, Error> {
    Direct::new(shards)
        .rank(NamespaceId::DEFAULT, &board())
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
                span: oleaph_storage::Span::new(start, oleaph_storage::End::Before(end)).unwrap(),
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
        .index(NamespaceId::DEFAULT, &line())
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
                span: oleaph_storage::Span::new(start, oleaph_storage::End::Before(end)).unwrap(),
            }
        ]
    );
    let refused = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([begun(), Reply::Failed("no".to_owned())])
    };
    assert!(index(&refused).is_err(), "a failed scan fails it");
}

#[test]
fn a_range_moves_on_from_a_split_and_stops_at_other_failures() {
    let shards = Scripted::new([misrouted(), Reply::Entries(Vec::new())]);
    assert_eq!(range(&shards), Ok(Vec::new()), "again after the split");
    assert_eq!(shards.pauses.lock().len(), 1, "after one pause");
    let failing = Scripted::new([Reply::Failed("no".to_owned())]);
    assert!(range(&failing).is_err());
    assert_eq!(failing.calls.lock().len(), 1, "not tried again");
    let splitting = Scripted::new(std::iter::repeat_n(misrouted(), TRIES + 1));
    assert!(
        matches!(range(&splitting), Err(Error::Misrouted(_))),
        "gives up"
    );
}

/// Shard `id` of the default namespace, from `start` to `end`.
fn stretch(id: u64, start: &[u8], end: oleaph_storage::End) -> Shard {
    Shard::new(
        NamespaceId::DEFAULT,
        ShardId::new(id),
        oleaph_storage::Span::new(start, end).unwrap(),
        oleaph_shard::Epoch::ZERO,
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
        .search(NamespaceId::DEFAULT, &search, Quality::Fast)
        .now_or_never()
        .unwrap();
    assert_eq!(found, Ok(vec![hit("apple", 3), hit("tea", 2)]));
    assert_eq!(
        *shards.calls.lock(),
        vec![Call::Search(search.clone()), Call::Search(search)],
        "one call a shard"
    );
}

#[test]
fn a_search_a_shard_cannot_answer_fails() {
    let shards = Scripted::new([Reply::NoReplica]);
    let found = Direct::new(&shards)
        .search(NamespaceId::DEFAULT, &Search::new("tea", 2), Quality::Fast)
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
        .search(NamespaceId::DEFAULT, &Search::new("tea", 2), Quality::Fast)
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
        .ask(NamespaceId::DEFAULT, "how is tea made?", Quality::Declared)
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
            at: Version::new(5),
            reply: Interpreted::Replied(b"green".to_vec()),
        }),
    ]);
    let answered = Direct::new(&shards)
        .ask(
            NamespaceId::DEFAULT,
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
        .ask(NamespaceId::DEFAULT, "what did I note?", Quality::Declared)
        .now_or_never()
        .unwrap();
    assert_eq!(answered, Ok(Answered::NeedsInput(asking)));
    assert_eq!(shards.calls.lock().len(), 1, "no call, no search");
}

#[test]
fn a_question_a_node_cannot_route_fails() {
    let shards = Scripted::new([Reply::NoReplica]);
    let answered = Direct::new(&shards)
        .ask(NamespaceId::DEFAULT, "how is tea made?", Quality::Declared)
        .now_or_never()
        .unwrap();
    assert!(answered.is_err(), "{answered:?}");
}

#[test]
fn a_byzantine_fault_tolerant_namespace_answers_a_question_with_a_search() {
    let mut shards = Scripted::new([Reply::Found(
        stretch(1, b"", oleaph_storage::End::Unbounded),
        vec![hit("tea", 2)],
    )]);
    shards.assurance = Some(Assurance::Bft);
    let answered = Direct::new(&shards)
        .ask(NamespaceId::DEFAULT, "how is tea made?", Quality::Fast)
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
        .search(
            NamespaceId::DEFAULT,
            &Search::new("tea", 2),
            Quality::Judged,
        )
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
fn a_search_is_ranked_as_its_namespace_declares_unless_asked() {
    let placed = vec![crate::Placed::new(2, 30)];
    let mut judged = found_on_two();
    judged.searchable = Some(oleaph_storage::Searchable::Judged);
    judged.judge = Some(placed.clone());
    // Shared, as a client is: the declared ranking passes through.
    let judged = std::sync::Arc::new(judged);
    let as_declared = Direct::new(&judged)
        .search(
            NamespaceId::DEFAULT,
            &Search::new("tea", 1),
            Quality::Declared,
        )
        .now_or_never()
        .unwrap();
    assert_eq!(as_declared.unwrap()[0].key(), b"kiwi", "judged as declared");
    let mut fast = found_on_two();
    fast.searchable = Some(oleaph_storage::Searchable::Judged);
    fast.judge = Some(placed);
    let asked = Direct::new(&fast)
        .search(NamespaceId::DEFAULT, &Search::new("tea", 1), Quality::Fast)
        .now_or_never()
        .unwrap();
    assert_eq!(asked.unwrap()[0].key(), b"apple", "fast when asked");
    assert!(fast.judged.lock().is_empty());
    let mut text = found_on_two();
    text.searchable = Some(oleaph_storage::Searchable::Text);
    let as_text = Direct::new(&text)
        .search(
            NamespaceId::DEFAULT,
            &Search::new("tea", 1),
            Quality::Declared,
        )
        .now_or_never()
        .unwrap();
    assert_eq!(as_text.unwrap()[0].key(), b"apple", "fast as declared");
}

#[test]
fn a_judged_search_with_no_judge_fails_and_with_nothing_found_asks_none() {
    let shards = found_on_two();
    let unjudged = Direct::new(&shards)
        .search(
            NamespaceId::DEFAULT,
            &Search::new("tea", 2),
            Quality::Judged,
        )
        .now_or_never()
        .unwrap();
    assert!(matches!(unjudged, Err(Error::Unjudged)), "{unjudged:?}");
    let mut empty = Scripted::new([Reply::Found(
        stretch(1, b"", oleaph_storage::End::Unbounded),
        Vec::new(),
    )]);
    empty.judge = Some(Vec::new());
    let nothing = Direct::new(&empty)
        .search(
            NamespaceId::DEFAULT,
            &Search::new("tea", 2),
            Quality::Judged,
        )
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
        .procedures(NamespaceId::DEFAULT)
        .now_or_never()
        .unwrap();
    assert_eq!(listed, Ok(vec![notes_about()]));
    assert_eq!(*shards.calls.lock(), vec![Call::Procedures]);
    let wrong = Scripted::new([Reply::NoReplica]);
    let failed = Direct::new(&wrong)
        .procedures(NamespaceId::DEFAULT)
        .now_or_never()
        .unwrap();
    assert!(failed.is_err(), "{failed:?}");
}

#[test]
fn a_byzantine_namespace_lists_no_procedures() {
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([Reply::Procedures(vec![notes_about()])])
    };
    let listed = Direct::new(&shards)
        .procedures(NamespaceId::DEFAULT)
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
            at: Version::new(5),
            reply: Interpreted::Replied(b"green".to_vec()),
        }),
    ]);
    let answered = Direct::new(&shards)
        .invoke(
            NamespaceId::DEFAULT,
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
            NamespaceId::DEFAULT,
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
fn a_procedure_the_namespace_lacks_is_not_invoked() {
    for (app, procedure) in [("notes", "below"), ("other", "about")] {
        let shards = Scripted::new([Reply::Procedures(vec![notes_about()])]);
        let invoked = Direct::new(&shards)
            .invoke(
                NamespaceId::DEFAULT,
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
fn a_message_whose_keys_lie_on_two_shards_is_not_run_across_them() {
    let delivery =
        oleaph_storage::Delivery::new(oleaph_storage::MessageId::new([1; 20]), Deadline::new(9));
    let call = oleaph_storage::Call::app(
        "shop".parse().unwrap(),
        b"p".to_vec(),
        Vec::new(),
        Vec::new(),
    )
    .with_shared(vec![b"z".to_vec()])
    .delivering(delivery);
    let halves = shard()
        .split(&oleaph_shard::Split::new(
            b"m".to_vec(),
            ShardId::new(2),
            shard().epoch(),
        ))
        .expect("splits");
    let shards = Scripted {
        installed: Some((
            oleaph_storage::Digest::of(b"shop 1"),
            oleaph_storage::Fuel::DEFAULT,
        )),
        ..Scripted::new([Reply::Misrouted(halves.left().clone())])
    };
    let ran = Direct::new(&shards)
        .run_call(NamespaceId::DEFAULT, &call)
        .now_or_never()
        .expect("ready");
    assert!(matches!(ran, Err(Error::Failed(_))), "{ran:?}");
    assert_eq!(shards.calls.lock().len(), 1, "no transaction begun");
}

/// A vertex added to partition `vgp`.
fn add_node(vgp: u16) -> oleaph_graph::Change {
    oleaph_graph::Change::AddNode {
        vgp: oleaph_graph::Vgp::new(vgp),
        labels: Vec::new(),
    }
}

fn graphed(answer: oleaph_graph::Answer) -> Reply {
    Reply::Applied(Outcome::Graphed {
        at: Version::new(5),
        answer,
    })
}

fn change_graph(
    shards: &Scripted,
    change: oleaph_graph::Change,
) -> Result<oleaph_graph::Answer, Error> {
    Direct::new(shards)
        .change_graph(NamespaceId::DEFAULT, change)
        .now_or_never()
        .expect("ready")
}

#[test]
fn a_change_to_the_graph_is_one_command_on_its_partitions_shard() {
    let refused = oleaph_graph::Answer::Refused(oleaph_graph::Refusal::ReservedLabel);
    let shards = Scripted::new([misrouted(), graphed(refused)]);
    assert_eq!(change_graph(&shards, add_node(7)), Ok(refused), "answered");
    assert_eq!(
        *shards.calls.lock(),
        [
            Call::Propose(Command::Graph(add_node(7))),
            Call::Propose(Command::Graph(add_node(7)))
        ],
        "tried again past a split"
    );
    let committed = Scripted::new([Reply::Applied(Outcome::Committed(Version::new(5)))]);
    assert!(
        matches!(change_graph(&committed, add_node(7)), Err(Error::Failed(_))),
        "a change to the graph is answered by the graph"
    );
}

#[test]
fn a_change_to_partitions_on_two_shards_or_none_is_refused_unsent() {
    // The second shard holds the slots from 8 on.
    let start = oleaph_storage::group::Slot::new(8).unwrap().start();
    let shards = Scripted {
        second: Some(Vec::leak(start.to_vec())),
        ..Scripted::default()
    };
    let from = oleaph_graph::GlobalVertexId::new(
        oleaph_graph::Vgp::new(1),
        lara_graph::NodeId::from(0_u32),
    );
    let to = oleaph_graph::GlobalVertexId::new(
        oleaph_graph::Vgp::new(9),
        lara_graph::NodeId::from(0_u32),
    );
    let across = oleaph_graph::Change::AddEdge(oleaph_graph::Ends::new(
        from,
        lara_graph::EdgeLabel::new(0),
        to,
    ));
    assert_eq!(change_graph(&shards, across), Err(Error::Scattered));
    assert!(
        matches!(
            change_graph(&shards, add_node(u16::MAX)),
            Err(Error::Failed(_))
        ),
        "no slot"
    );
    assert!(shards.calls.lock().is_empty(), "nothing sent");
}

#[test]
fn a_vertexs_neighbors_are_read_from_its_partitions_shard() {
    let vertex = oleaph_graph::GlobalVertexId::new(
        oleaph_graph::Vgp::new(3),
        lara_graph::NodeId::from(1_u32),
    );
    let read = oleaph_graph::Neighbors::new(
        vertex,
        lara_graph::EdgeLabel::new(0),
        lara_graph::Direction::Outgoing,
    );
    let shards = Scripted::new([misrouted(), Reply::Neighbors(Ok(vec![vertex]))]);
    let found = Direct::new(&shards)
        .neighbors(NamespaceId::DEFAULT, read)
        .now_or_never()
        .expect("ready");
    assert_eq!(found, Ok(Ok(vec![vertex])), "found");
    assert_eq!(
        *shards.calls.lock(),
        [Call::LatestNeighbors(read), Call::LatestNeighbors(read)],
        "tried again past a split"
    );
    let beyond = oleaph_graph::Neighbors::new(
        oleaph_graph::GlobalVertexId::new(
            oleaph_graph::Vgp::new(u16::MAX),
            lara_graph::NodeId::from(1_u32),
        ),
        lara_graph::EdgeLabel::new(0),
        lara_graph::Direction::Outgoing,
    );
    let unsent = Scripted::new([]);
    let refused = Direct::new(&unsent)
        .neighbors(NamespaceId::DEFAULT, beyond)
        .now_or_never()
        .expect("ready");
    assert!(matches!(refused, Err(Error::Failed(_))), "no slot");
    assert!(unsent.calls.lock().is_empty(), "nothing sent");
    let failed = Scripted::new([Reply::Failed("down".to_owned())]);
    let answered = Direct::new(&failed)
        .neighbors(NamespaceId::DEFAULT, read)
        .now_or_never()
        .expect("ready");
    assert_eq!(
        answered,
        Err(Error::Failed("down".to_owned())),
        "not tried again"
    );
}

/// Vertex `node` of partition `vgp`.
fn vertex(vgp: u16, node: u32) -> oleaph_graph::GlobalVertexId {
    oleaph_graph::GlobalVertexId::new(oleaph_graph::Vgp::new(vgp), lara_graph::NodeId::new(node))
}

const FOLLOWS: crate::Step = crate::Step::new(
    lara_graph::EdgeLabel::new(2),
    lara_graph::Direction::Outgoing,
);

/// A read of whom each of `vertices` follows, at the clock's 100.
fn hop(vertices: &[oleaph_graph::GlobalVertexId]) -> Call {
    let read = |vertex: &_| {
        oleaph_graph::Neighbors::new(
            *vertex,
            lara_graph::EdgeLabel::new(2),
            lara_graph::Direction::Outgoing,
        )
    };
    Call::NeighborsAsOf(crate::AsOf::new(
        Deadline::new(100),
        vertices.iter().map(read).collect(),
    ))
}

type Reached = Result<Result<Vec<oleaph_graph::GlobalVertexId>, oleaph_graph::Refusal>, Error>;

/// Where two hops of [`FOLLOWS`] on `shards` lead from `starts`.
fn two_hops(shards: &Scripted, starts: &[oleaph_graph::GlobalVertexId]) -> Reached {
    let reached = crate::Snapshot::now(shards, NamespaceId::DEFAULT)
        .follow(starts.iter().copied(), &[FOLLOWS, FOLLOWS])
        .now_or_never()
        .unwrap_or(Err(Error::Unanswered))?;
    Ok(reached.map(|reached| reached.into_iter().collect()))
}

#[test]
fn a_traversal_reads_every_hop_as_of_one_moment() {
    let now = crate::Snapshot::now(&Scripted::default(), NamespaceId::DEFAULT).moment();
    assert_eq!(now, Deadline::new(100), "the coordinators' clock");
    let [a, b, c, d] = [vertex(1, 1), vertex(1, 2), vertex(9000, 1), vertex(9000, 2)];
    let found = |found: Vec<Vec<_>>| Reply::NeighborsAsOf(found.into_iter().map(Ok).collect());
    let shards = Scripted {
        // Where the slot of partition 8192 starts.
        second: Some(&[0xFF, 0x20, 0x00]),
        ..Scripted::new([
            found(vec![vec![b, c, c]]),
            found(vec![vec![d]]),
            found(vec![vec![d, a]]),
        ])
    };
    assert_eq!(two_hops(&shards, &[a]), Ok(Ok(vec![a, d])), "each once");
    assert_eq!(
        *shards.calls.lock(),
        [hop(&[a]), hop(&[b]), hop(&[c])],
        "one call to each shard a hop"
    );
}

#[test]
fn a_snapshot_asks_again_only_for_what_it_did_not_read() {
    let [a, c] = [vertex(1, 1), vertex(9000, 1)];
    let open = Unsettled::Open {
        closed: Deadline::new(99),
    };
    let shards = Scripted {
        second: Some(&[0xFF, 0x20, 0x00]),
        ..Scripted::new([
            Reply::NeighborsAsOf(vec![Ok(Vec::new())]),
            Reply::Unsettled(open),
            misrouted(),
            Reply::NeighborsAsOf(vec![Ok(Vec::new())]),
        ])
    };
    assert_eq!(two_hops(&shards, &[a, c]), Ok(Ok(Vec::new())));
    assert_eq!(
        *shards.calls.lock(),
        [hop(&[a]), hop(&[c]), hop(&[c]), hop(&[c])]
    );
    assert_eq!(shards.pauses.lock().len(), 2, "it waited before each");
}

#[test]
fn a_snapshot_moves_the_clock_of_a_byzantine_shard_on() {
    let a = vertex(1, 1);
    let open = Unsettled::Open {
        closed: Deadline::new(99),
    };
    let shards = Scripted {
        assurance: Some(Assurance::Bft),
        ..Scripted::new([
            Reply::Unsettled(open),
            Reply::Applied(Outcome::Committed(Version::new(4))),
            Reply::NeighborsAsOf(vec![Ok(Vec::new())]),
        ])
    };
    assert_eq!(two_hops(&shards, &[a]), Ok(Ok(Vec::new())));
    let nothing = Call::Propose(Command::Kv(WriteBatch::new()));
    assert_eq!(*shards.calls.lock(), [hop(&[a]), nothing, hop(&[a])]);
}

#[test]
fn a_snapshot_a_shard_forgot_or_answers_wrongly_fails() {
    let a = vertex(1, 1);
    let forgotten = Scripted::new([Reply::Unsettled(Unsettled::Forgotten)]);
    assert_eq!(
        two_hops(&forgotten, &[a]),
        Err(Error::Unsettled(Unsettled::Forgotten)),
        "a new one may be read"
    );
    let missing = oleaph_graph::Refusal::Unheld(oleaph_graph::Vgp::new(1));
    let refused = Scripted::new([Reply::NeighborsAsOf(vec![Err(missing)])]);
    assert_eq!(
        two_hops(&refused, &[a]),
        Ok(Err(missing)),
        "why it read none"
    );
    let short = Scripted::new([Reply::NeighborsAsOf(Vec::new())]);
    assert!(matches!(two_hops(&short, &[a]), Err(Error::Failed(_))));
}

#[test]
fn a_snapshot_resolves_the_expired_transaction_in_its_way() {
    let a = vertex(1, 1);
    let held = Abort::Held {
        by: TxnId::new(3),
        primary: Primary::new(NamespaceId::DEFAULT, "a"),
        deadline: Deadline::new(50),
    };
    let aborted = || Reply::Applied(Outcome::Aborted(Abort::RolledBack(TxnId::new(3))));
    let shards = Scripted::new([
        Reply::Refused(held),
        Reply::Begun {
            shard: Shard::first(),
            at: Version::new(1),
        },
        aborted(),
        aborted(),
        Reply::NeighborsAsOf(vec![Ok(Vec::new())]),
    ]);
    assert_eq!(two_hops(&shards, &[a]), Ok(Ok(Vec::new())));
    let is_decision = |call: &&Call| matches!(call, Call::Propose(Command::Decide(_)));
    let decided = shards.calls.lock().iter().filter(is_decision).count();
    assert_eq!(decided, 2, "at its primary, then where it was held");
}
