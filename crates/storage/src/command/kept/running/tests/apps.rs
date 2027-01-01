//! Calls of apps by name, and shards whose keys only apps may write.

use std::sync::Arc;

use oleaph_codec::Reader;
use oleaph_crypto::Principal;
use oleaph_levels::Level;

use super::{apply, called, interpreting, unmetered};
use crate::across::{Deadline, Moments, Stamp};
use crate::command::Command;
use crate::command::app::AppName;
use crate::command::body::{Access, Digest, Writing};
use crate::command::call::Caller;
use crate::command::call::{Call, Target};
use crate::command::install::{DaemonName, Install, Writers};
use crate::command::outcall::cause::Cause;
use crate::command::outcall::daemon::{DaemonCall, DaemonTurn};
use crate::command::outcall::mail::{MailId, Mailed};
use crate::command::outcall::message::{Delivery, Message, MessageId};
use crate::command::outcall::{Outcall, Outcalled, Recipient, Response, Sent, Unanswered};
use crate::command::script::{Lives, Op, Script, When};
use crate::command::txn::{ReadSet, Transaction, WriteBatch};
use crate::group;
use crate::outcome::{Abort, Interpreted, Outcome};
use crate::span::{End, SpaceId, Span, Spans};
use crate::state::{KvState, Memory};
use crate::version::Version;
use crate::{Editions, Lineup, Listed, Modules, Revision};

pub(super) fn shop() -> AppName {
    "shop".parse().unwrap()
}

/// A call of the app `shop`, on the keys of the name `n`.
pub(super) fn of_shop() -> Call {
    Call::app(
        shop(),
        b"p".to_vec(),
        vec![group::key(b"n", b"")],
        vec![b"arg".to_vec()],
    )
}

/// The key of the name `name` in the area of `shop`.
pub(super) fn in_shop(name: &[u8]) -> Vec<u8> {
    [b"app/shop/".as_slice(), &group::key(name, b"")].concat()
}

pub(super) fn install(state: &mut KvState, version: u64, install: Install) -> Outcome {
    state
        .apply(Version::new(version), Command::Install(install))
        .unwrap_or_else(|never| match never {})
}

pub(super) fn version(body: &str) -> Install {
    Install::App {
        app: shop(),
        body: body.as_bytes().to_vec(),
    }
}

/// How an app writes the first format by the record of the stamp `stamp`.
pub(super) fn stamped(stamp: u64) -> Writing {
    (0..stamp).fold(Writing::FIRST, |writing, _| writing.stamped())
}

/// The shop alone, at `editions` since `changes` changes.
pub(super) fn listing(changes: u64, editions: Editions) -> Install {
    let apps = [(shop(), Listed::Recorded(editions))].into();
    Install::Versions(Lineup::new(Revision::new(changes), apps))
}

pub(super) fn command(state: &mut KvState, version: u64, command: Command) -> Outcome {
    let outcome = state.apply(Version::new(version), command);
    unmetered(outcome.unwrap_or_else(|never| match never {}))
}

#[test]
fn an_app_runs_the_version_installed_as_it_applies() {
    interpreting();
    let mut state = KvState::default();
    assert_eq!(
        apply(&mut state, 1, of_shop()),
        Outcome::Aborted(Abort::Uninstalled),
        "not installed yet"
    );
    assert_eq!(
        install(&mut state, 2, version("echo")),
        Outcome::Committed(Version::new(2))
    );
    let echoed = [group::key(b"n", b""), b"arg".to_vec()].concat();
    assert_eq!(
        apply(&mut state, 3, of_shop()),
        Outcome::Called {
            at: Stamp::new(Version::new(2), Deadline::ZERO),
            reply: Interpreted::Replied(echoed),
            burned: 0
        }
    );
    assert_eq!(
        state.procedure(Digest::component(b"echo")).as_deref(),
        Some(b"echo".as_slice())
    );
    assert_eq!(
        state.apps().collect::<Vec<_>>(),
        [(&shop(), &Editions::new(Digest::component(b"echo")))]
    );
    let _new = install(&mut state, 4, version("set n v"));
    assert_eq!(
        apply(&mut state, 5, of_shop()),
        called(5, ""),
        "the new one"
    );
    assert_eq!(
        state.get(&in_shop(b"n")).unwrap().as_deref(),
        Some(b"v".as_slice()),
        "in the app's area"
    );
    let _gone = install(&mut state, 6, Install::Removal(shop()));
    assert_eq!(
        apply(&mut state, 7, of_shop()),
        Outcome::Aborted(Abort::Uninstalled),
        "removed"
    );
}

#[test]
fn a_call_of_an_app_runs_the_body_where_the_shard_keeps_it() {
    interpreting();
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, version("where"));
    let kept = state.procedure(Digest::component(b"where")).unwrap();
    let kept = format!("{:p}", &raw const *kept);
    // A body is megabytes, too many to copy for each call.
    assert_eq!(apply(&mut state, 2, of_shop()), called(1, &kept));
}

/// Has the body `echo` at once, and no other.
#[derive(Debug)]
struct Echo;

impl Modules for Echo {
    fn fetch(&self, digest: Digest) -> Option<Arc<[u8]>> {
        const BODY: &[u8] = b"echo";
        digest.names_component(BODY).then(|| BODY.into())
    }
}

#[test]
fn a_state_reading_from_a_source_tells_what_that_lacked() {
    interpreting();
    let runs = |body: &[u8]| listing(1, Editions::new(Digest::component(body)));
    let ran = |body: &[u8]| {
        let mut state = KvState::default().reading_from(Arc::new(Echo));
        let _installed = install(&mut state, 1, runs(body));
        assert_eq!(state.lacked(), None, "not called yet");
        let outcome = apply(&mut state, 2, of_shop());
        (matches!(outcome, Outcome::Called { .. }), state.lacked())
    };
    assert_eq!(ran(b"echo"), (true, None));
    let gone = b"a version recorded no more";
    assert_eq!(ran(gone).1, Some(Digest::component(gone)));
}

#[test]
fn a_call_of_an_app_brings_no_body() {
    interpreting();
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, version("echo"));
    let carrying = of_shop().with_body(b"echo".to_vec());
    assert_eq!(
        apply(&mut state, 2, carrying),
        Outcome::Aborted(Abort::Misdigested)
    );
}

#[test]
fn a_call_of_an_app_names_it_and_round_trips() {
    let call = of_shop();
    assert_eq!(call.target(), &Target::App(shop()));
    assert_eq!(call.app_name(), Some(&shop()));
    assert_eq!(call.digest(), None);
    let encoded = Command::Call(call.clone()).encode().unwrap();
    assert_eq!(
        Command::decode(Level::FIRST, encoded.payload()).unwrap(),
        Command::Call(call)
    );
    let installed = Command::Install(version("echo")).encode().unwrap();
    assert_eq!(
        Command::decode(Level::FIRST, installed.payload()).unwrap(),
        Command::Install(version("echo"))
    );
    let script = Call::new(Digest::component(b"x"), Vec::new(), Vec::new());
    assert_eq!(script.app_name(), None);
    assert_eq!(script.digest(), Some(Digest::component(b"x")));
}

#[test]
fn a_call_of_an_app_carries_who_made_it() {
    let signer = Principal::from_bytes(&[7; 29]).unwrap();
    assert_eq!(of_shop().caller(), Caller::Anonymous, "no one unless named");
    for caller in [Caller::Anonymous, Caller::Principal(signer), Caller::Shard] {
        let call = of_shop().by(caller.clone());
        assert_eq!(call.caller(), caller);
        let encoded = Command::Call(call.clone()).encode().unwrap();
        assert_eq!(
            Command::decode(Level::FIRST, encoded.payload()).unwrap(),
            Command::Call(call),
            "{caller:?} round trips"
        );
    }
    assert_eq!(
        of_shop().by(Caller::Shard).by(Caller::Anonymous),
        of_shop(),
        "no one is as no caller named"
    );
    let script = Call::new(Digest::component(b"x"), Vec::new(), Vec::new());
    assert_eq!(
        script.clone().by(Caller::Principal(signer)),
        script,
        "a call by digest is made by no one"
    );
    let message = Message::new(shop(), b"p", Vec::new(), Vec::new());
    let sent = Sent::new(shop(), Outcall::to(Recipient::App(message), b"h"));
    assert_eq!(Call::delivered(&sent), None, "not yet kept");
    let sent = sent.stamped((b"home", (Version::new(1), 0), Deadline::ZERO), |to| {
        panic!("no mail to {to}")
    });
    assert_eq!(
        Call::delivered(&sent).map(|call| call.caller()),
        Some(Caller::Shard),
        "the shard delivers a message"
    );
}

#[test]
fn a_caller_that_is_no_principal_does_not_decode() {
    let mut out = Vec::new();
    of_shop().by(Caller::Shard).encode(&mut out).unwrap();
    // The caller's tag comes before the tag of the request's number, the
    // proof's tag, the person's tag, the tag of what it draws of, the body's tag, the callee's tag,
    // the procedure's name `p`, length prefixed, the access's tag, and the tag
    // of the answers it has.
    let at = out.len() - 1 - (1 + 1 + 1 + 1 + 1 + 1 + 4 + 1 + 1 + 1);
    assert_eq!(out.get(at), Some(&2), "the shard's tag");
    let mut unknown = out.clone();
    unknown[at] = 4;
    assert_eq!(
        Call::decode(&mut Reader::new(&unknown)),
        Err(oleaph_codec::DecodeError::Tag(4))
    );
    let mut long = out[..at].to_vec();
    long.push(1);
    oleaph_codec::put_bytes(&mut long, &[0; 30]).unwrap();
    long.extend_from_slice(&out[at + 1..]);
    assert_eq!(
        Call::decode(&mut Reader::new(&long)),
        Err(oleaph_codec::DecodeError::Invalid),
        "a principal holds at most 29 bytes"
    );
}

#[test]
fn a_call_of_an_app_that_is_no_procedure_does_not_decode() {
    let mut out = vec![1];
    shop().encode(&mut out).unwrap();
    // No keys, no arguments, no area, the version it runs, no shared prefixes, no delivery, no
    // caller, no number of a request, no proof, no person, nothing to draw of, no body, a
    // script, which may write.
    out.extend_from_slice(&[0; 23]);
    assert_eq!(
        Call::decode(&mut Reader::new(&out)),
        Err(oleaph_codec::DecodeError::Invalid)
    );
}

//= docs/apps.md#limits
//# who writes the space: its apps alone, or `anyone`
#[test]
fn only_apps_write_a_guarded_shard_and_anyone_reads_it() {
    interpreting();
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, version("set n v"));
    let _guarded = install(&mut state, 2, Install::Writers(Writers::Apps));
    assert_eq!(state.writers(), Writers::Apps);
    let key = group::key(b"n", b"");
    let refused = [
        Command::Kv(WriteBatch::new().put(key.clone(), b"x".to_vec())),
        Command::Txn(Transaction::new(
            Version::new(2),
            ReadSet::default(),
            WriteBatch::new().put(key.clone(), b"x".to_vec()),
        )),
        Command::Script(Script::new().then(Op::Put {
            key: key.clone(),
            value: b"x".to_vec(),
            when: When::Always,
            lives: Lives::AsBefore,
        })),
        Command::Call(
            Call::procedure(
                Digest::component(b"set n w"),
                b"p".to_vec(),
                vec![key.clone()],
                Vec::new(),
            )
            .with_body(b"set n w".to_vec()),
        ),
    ];
    for (at, writing) in (3..).zip(refused) {
        assert_eq!(
            command(&mut state, at, writing.clone()),
            Outcome::Aborted(Abort::Guarded),
            "{writing:?}"
        );
    }
    assert_eq!(state.get(&key).unwrap(), None, "nothing written");
    let reading = Command::Script(Script::new().then(Op::Get { key: key.clone() }));
    assert!(
        matches!(command(&mut state, 10, reading), Outcome::Ran { .. }),
        "a read runs"
    );
    assert_eq!(apply(&mut state, 11, of_shop()), called(11, ""));
    assert_eq!(
        state.get(&in_shop(b"n")).unwrap().as_deref(),
        Some(b"v".as_slice()),
        "the app wrote its area"
    );
    let _open = install(&mut state, 12, Install::Writers(Writers::Anyone));
    assert!(matches!(
        command(
            &mut state,
            13,
            Command::Kv(WriteBatch::new().put(key, b"x".to_vec()))
        ),
        Outcome::Committed(_)
    ));
}

#[test]
fn apps_and_writers_outlive_encoding_reopening_and_splits() {
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, version("echo"));
    let _guarded = install(&mut state, 2, Install::Writers(Writers::Apps));
    let grants = "read:users/"
        .parse::<crate::command::install::Grants>()
        .unwrap();
    let _granted = install(
        &mut state,
        3,
        Install::Grants {
            app: shop(),
            grants: grants.clone(),
        },
    );
    let mut out = Vec::new();
    state.encode(&mut out).unwrap();
    let decoded = KvState::decode(&mut Reader::new(&out)).unwrap();
    let mut head = Vec::new();
    state.encode_head(&mut head).unwrap();
    let reopened = KvState::reopen(&mut Reader::new(&head), Memory::default()).unwrap();
    let right = state
        .split_off(b"m", Memory::default())
        .unwrap_or_else(|never| match never {});
    for kept in [&state, &right, &decoded, &reopened] {
        assert_eq!(
            kept.apps().collect::<Vec<_>>(),
            [(&shop(), &Editions::new(Digest::component(b"echo")))]
        );
        assert_eq!(kept.writers(), Writers::Apps);
        assert_eq!(kept.grants().collect::<Vec<_>>(), [(&shop(), &grants)]);
    }
}

#[test]
fn only_its_app_writes_an_apps_area_while_it_is_installed() {
    interpreting();
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, version("set n v"));
    let (key, beside) = (in_shop(b"n"), b"app/shopping/n".to_vec());
    let writing = |written: &[u8]| {
        [
            Command::Kv(WriteBatch::new().put(written.to_vec(), b"x".to_vec())),
            Command::Txn(Transaction::new(
                Version::new(1),
                ReadSet::default(),
                WriteBatch::new().put(written.to_vec(), b"x".to_vec()),
            )),
            Command::Script(Script::new().then(Op::Put {
                key: written.to_vec(),
                value: b"x".to_vec(),
                when: When::Always,
                lives: Lives::AsBefore,
            })),
        ]
    };
    for (at, refused) in (2..).zip(writing(&key)) {
        assert_eq!(
            command(&mut state, at, refused.clone()),
            Outcome::Aborted(Abort::Guarded),
            "{refused:?}"
        );
    }
    assert_eq!(state.get(&key).unwrap(), None, "nothing written");
    for (at, open) in (5..).zip(writing(&beside)) {
        assert!(
            !matches!(command(&mut state, at, open), Outcome::Aborted(_)),
            "another app's area, which no app installed keeps"
        );
    }
    let whole = Call::app(shop(), b"p".to_vec(), Vec::new(), Vec::new());
    assert_eq!(whole.area(), Some(b"app/shop/".to_vec()));
    assert!(whole.declares(&key) && !whole.declares(&beside));
    assert_eq!(apply(&mut state, 8, whole), called(8, ""), "the whole area");
    assert_eq!(state.get(&key).unwrap().as_deref(), Some(b"v".as_slice()));
    let _gone = install(&mut state, 9, Install::Removal(shop()));
    for (at, open) in (10..).zip(writing(&key)) {
        assert!(
            !matches!(command(&mut state, at, open), Outcome::Aborted(_)),
            "no app keeps it once removed"
        );
    }
}

#[test]
fn an_app_reaches_keys_outside_its_area_only_as_granted() {
    use crate::command::install::Grants;
    interpreting();
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, version("read users/1\nput users/2 b"));
    let _user = command(
        &mut state,
        2,
        Command::Kv(WriteBatch::new().put(b"users/1".to_vec(), b"a".to_vec())),
    );
    let reading = || {
        Call::app(shop(), b"p".to_vec(), Vec::new(), Vec::new())
            .with_shared(vec![b"users/".to_vec()])
    };
    assert_eq!(reading().shared(), [b"users/".to_vec()]);
    assert!(reading().declares(b"users/9") && !reading().declares(b"orders/9"));
    assert_eq!(
        apply(&mut state, 3, reading()),
        Outcome::Aborted(Abort::Ungranted),
        "declared, not granted"
    );
    let grant = |grant: &str| Install::Grants {
        app: shop(),
        grants: grant.parse::<Grants>().unwrap(),
    };
    let _read = install(&mut state, 4, grant("read:users/"));
    assert_eq!(
        apply(&mut state, 5, reading()),
        Outcome::Aborted(Abort::Ungranted),
        "read, but written"
    );
    assert_eq!(state.get(b"users/2").unwrap(), None);
    let _write = install(&mut state, 6, grant("write:users/"));
    assert_eq!(apply(&mut state, 7, reading()), called(7, "a"));
    assert_eq!(
        state.get(b"users/2").unwrap().as_deref(),
        Some(b"b".as_slice())
    );
    assert_eq!(state.grants().count(), 1);
    let _none = install(
        &mut state,
        8,
        Install::Grants {
            app: shop(),
            grants: Grants::NONE,
        },
    );
    assert_eq!(state.grants().count(), 0, "no grants, no entry");
    assert_eq!(
        apply(&mut state, 9, reading()),
        Outcome::Aborted(Abort::Ungranted)
    );
    let by_digest =
        Call::new(Digest::component(b"x"), Vec::new(), Vec::new()).with_shared(vec![b"a".to_vec()]);
    assert!(
        by_digest.shared().is_empty(),
        "a call by digest names keys as they are"
    );
    let encoded = Command::Call(reading()).encode().unwrap();
    assert_eq!(
        Command::decode(Level::FIRST, encoded.payload()).unwrap(),
        Command::Call(reading())
    );
}

/// Prepares writes of `writes` at `version`, as a call of `by` wrote
/// them if it names one.
pub(super) fn prepare(
    state: &mut KvState,
    version: u64,
    writes: WriteBatch,
    by: Option<Digest>,
) -> Outcome {
    use crate::across::{Deadline, Primary, TxnId};
    use crate::command::two_phase::{Part, Prepare};
    use crate::span::SpaceId;

    let first = writes.ops().first().map(|op| op.key().to_vec()).unwrap();
    let transaction = Transaction::new(Version::new(2), ReadSet::default(), writes);
    let part = Part::new(SpaceId::DEFAULT, transaction);
    let part = match by {
        Some(digest) => part.by(shop(), digest),
        None => part,
    };
    let primary = Primary::new(SpaceId::DEFAULT, first);
    let txn = TxnId::new(u128::from(version));
    let prepared = Prepare::alone(txn, primary, Deadline::from_millis(100), part).unwrap();
    command(state, version, Command::Prepare(prepared))
}

#[test]
fn a_part_an_app_wrote_across_shards_prepares_as_the_apps_own() {
    interpreting();
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, version("set n v"));
    let _guarded = install(&mut state, 2, Install::Writers(Writers::Apps));
    let digest = Digest::component(b"set n v");
    // Each its own key, so that no part waits for another's lock.
    let own = |name: &[u8]| WriteBatch::new().put(in_shop(name), b"x".to_vec());
    assert_eq!(
        prepare(&mut state, 3, own(b"a"), None),
        Outcome::Aborted(Abort::Guarded),
        "no app's"
    );
    assert_eq!(
        prepare(&mut state, 4, own(b"b"), Some(digest)),
        Outcome::Prepared {
            version: Version::new(2),
            moments: Moments::past(Deadline::ZERO)
        },
        "the app's own area"
    );
    let outside = WriteBatch::new().put(b"elsewhere".to_vec(), b"x".to_vec());
    assert_eq!(
        prepare(&mut state, 5, outside, Some(digest)),
        Outcome::Aborted(Abort::Ungranted),
        "outside it"
    );
    assert_eq!(
        prepare(
            &mut state,
            6,
            own(b"c"),
            Some(Digest::component(b"set n w"))
        ),
        Outcome::Aborted(Abort::Reinstalled),
        "ran ahead on another version"
    );
    let _removed = install(&mut state, 7, Install::Removal(shop()));
    assert_eq!(
        prepare(&mut state, 8, own(b"d"), Some(digest)),
        Outcome::Aborted(Abort::Uninstalled),
        "no longer installed"
    );
}

#[test]
fn an_answer_awaits_the_transaction_that_holds_its_handlers_keys() {
    use crate::Decision;
    use crate::across::{Primary, TxnId};
    use crate::command::outcall::OutcallId;
    use crate::command::two_phase::Decide;

    interpreting();
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, version("later\nset n v"));
    assert_eq!(apply(&mut state, 2, of_shop()), called(2, ""));
    assert_eq!(
        state.version(),
        Version::new(2),
        "the timer is named by a version no later call has"
    );
    let digest = Digest::component(b"later\nset n v");
    let own = WriteBatch::new().put(in_shop(b"n"), b"x".to_vec());
    assert!(matches!(
        prepare(&mut state, 3, own, Some(digest)),
        Outcome::Prepared { .. }
    ));
    let id = OutcallId::new(Version::new(2), 0);
    let fired = Command::Outcalled(Outcalled::new(
        id,
        Ok(Response::new(200, Vec::new(), Vec::new())),
    ));
    assert!(matches!(
        command(&mut state, 4, fired.clone()),
        Outcome::Aborted(Abort::Held { .. } | Abort::Locked { .. })
    ));
    assert_eq!(state.outbox().count(), 1, "awaited still");
    let decided = Decide::new(
        TxnId::new(3),
        Primary::new(SpaceId::DEFAULT, in_shop(b"n")),
        Deadline::from_millis(100),
        Decision::Abort,
    );
    let _released = command(&mut state, 5, Command::Decide(decided));
    assert_eq!(command(&mut state, 6, fired), called(6, ""));
    assert_eq!(state.outbox().count(), 0, "taken");
    assert_eq!(
        state.get(&in_shop(b"n")).unwrap().as_deref(),
        Some(b"v".as_slice())
    );
}

#[test]
fn what_came_of_a_mail_is_handed_on_once_by_the_number_of_the_mail() {
    interpreting();
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, version("mail\nset n v"));
    assert_eq!(apply(&mut state, 2, of_shop()), called(2, ""));
    let (id, sent) = state.outbox().next().unwrap();
    let mail = sent.outcall().mail().unwrap();
    let (number, home) = (mail.posted().unwrap().id(), Call::handling(sent).home());
    assert_eq!(state.posted(number), Some((id, mail)));
    let told = |which| Mailed::new(which, home.clone(), Ok(answer(b"long")));
    assert_eq!(told(number).id(), number);
    assert_eq!(
        state.mailed(told(number)),
        Ok(Outcalled::new(id, Ok(answer(b"long"))))
    );
    let longer = Mailed::new(number, home.clone(), Ok(answer(b"too long")));
    assert_eq!(
        state.mailed(longer),
        Ok(Outcalled::new(id, Err(Unanswered::TooLarge))),
        "than its app takes"
    );

    let unawaited = Outcome::Aborted(Abort::Unawaited);
    let another = MailId::from([1; MailId::LEN]);
    assert_eq!(
        command(&mut state, 3, Command::Mailed(told(another))),
        unawaited
    );
    assert_eq!(state.outbox().count(), 1, "awaited still");
    let told = Command::Mailed(told(number));
    assert_eq!(command(&mut state, 4, told.clone()), called(4, ""));
    assert_eq!(state.outbox().count(), 0, "taken");
    assert_eq!(
        state.get(&in_shop(b"n")).unwrap().as_deref(),
        Some(b"v".as_slice())
    );
    assert_eq!(command(&mut state, 5, told.clone()), unawaited, "once");
    let here = |start: &[u8]| Spans::from(Span::new(start.to_vec(), End::Unbounded).unwrap());
    assert!(told.fits(SpaceId::DEFAULT, &here(&home)));
    assert!(!told.fits(SpaceId::DEFAULT, &here(b"b")), "another shard's");
}

/// An answer of `body`.
fn answer(body: &[u8]) -> Response {
    Response::new(200, Vec::new(), body.to_vec())
}

#[test]
fn a_message_is_taken_once_never_after_its_moment_and_remembered_an_hour_more() {
    interpreting();
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, version("set n v"));
    let at = |on: &mut KvState, version: u64, moment: u64, call: Call| {
        on.apply_noting(
            Version::new(version),
            Deadline::from_millis(moment),
            Command::Call(call),
            |_| {},
        )
        .unwrap_or_else(|never| match never {})
    };
    // What runs burns some fuel, and what was taken before none.
    let replied = |version, moment, burned| Outcome::Called {
        at: Stamp::new(Version::new(version), Deadline::from_millis(moment)),
        reply: Interpreted::Replied(Vec::new()),
        burned,
    };
    let delivery = |id: u8| Delivery::new(MessageId::new([id; 20]), Deadline::from_millis(100));
    let first = of_shop().delivering(delivery(1));
    assert_eq!(at(&mut state, 2, 10, first.clone()), replied(2, 10, 1));
    let _new = install(&mut state, 3, version("set n w"));
    assert_eq!(
        at(&mut state, 4, 20, first.clone()),
        replied(2, 20, 0),
        "taken before: the first reply, and nothing runs"
    );
    assert_eq!(
        state.get(&in_shop(b"n")).unwrap().as_deref(),
        Some(b"v".as_slice())
    );
    assert_eq!(
        at(&mut state, 5, 30, of_shop().delivering(delivery(2))),
        replied(5, 30, 2),
        "another message runs"
    );
    assert_eq!(
        at(&mut state, 6, 101, first.clone()),
        replied(2, 101, 0),
        "past its moment, taken before: the first reply still"
    );
    assert_eq!(
        at(&mut state, 7, 102, of_shop().delivering(delivery(3))),
        Outcome::Aborted(Abort::Expired),
        "past its moment, never taken"
    );
    // An hour after its moment the shard forgets it took the message, and
    // can no longer tell.
    let forgotten = 100 + 60 * 60 * 1000 + 1;
    assert_eq!(
        at(&mut state, 8, forgotten, first),
        Outcome::Aborted(Abort::Unrecalled),
        "taken, then forgotten"
    );
    assert_eq!(
        at(&mut state, 9, forgotten, of_shop().delivering(delivery(3))),
        Outcome::Aborted(Abort::Unrecalled),
        "never taken, and so long after"
    );
}

/// The call of the daemon `bot` that `place` tells from others of its turn at
/// `position`.
fn of_bot(position: u64, place: u8) -> Call {
    let bot: DaemonName = "bot".parse().unwrap();
    let turn = DaemonTurn::new(1, position, 1);
    let numbered = DaemonCall::new(bot.clone(), turn, [place; 32]);
    of_shop().from_daemon(bot, Some(numbered))
}

//= docs/daemons.md#calling-an-app
//# The app does not run it a second time: the program gets the first reply.
#[test]
fn a_daemon_s_call_runs_once_until_its_next_turn() {
    interpreting();
    let mut first = KvState::default();
    let _installed = install(&mut first, 1, version("set n v"));
    let replied = |version| Outcome::Called {
        at: Stamp::new(Version::new(version), Deadline::ZERO),
        reply: Interpreted::Replied(Vec::new()),
        burned: 0,
    };
    let call = |on: &mut KvState, version, call| command(on, version, Command::Call(call));
    assert_eq!(call(&mut first, 2, of_bot(1, 1)), replied(2));
    let _new = install(&mut first, 3, version("set n w"));
    let holds = |of: &KvState| {
        let held = of.get(&in_shop(b"n")).unwrap();
        held.map(std::borrow::Cow::into_owned)
    };

    let mut out = Vec::new();
    first.encode(&mut out).unwrap();
    let mut state = KvState::decode(&mut Reader::new(&out)).unwrap();
    assert_eq!(call(&mut state, 4, of_bot(1, 1)), replied(2), "again");
    assert_eq!(holds(&state).as_deref(), Some(&b"v"[..]), "nothing ran");

    // Either half of a split may be asked for it.
    let mut left = state.clone();
    let right = left.split_off(b"app/shop/", Memory::default());
    let mut right = right.unwrap_or_else(|never| match never {});
    for half in [&mut left, &mut right] {
        let again = half.recalled(&Command::Call(of_bot(1, 1)));
        assert_eq!(again, Some(replied(2)));
        assert_eq!(half.comes_to(&of_bot(1, 1)), Some(replied(2)));
        assert!(half.has_run(&of_bot(1, 1)));
        assert_eq!(half.comes_to(&of_bot(1, 2)), None, "it may run");
        assert!(!half.has_run(&of_bot(1, 2)));
    }

    assert_eq!(call(&mut state, 5, of_bot(1, 2)), replied(5), "another");
    assert_eq!(holds(&state).as_deref(), Some(&b"w"[..]));
    assert_eq!(
        call(&mut state, 6, of_bot(2, 1)),
        replied(6),
        "the next turn"
    );
    let late = Outcome::Aborted(Abort::Unrecalled);
    assert_eq!(call(&mut state, 7, of_bot(1, 1)), late, "one that is over");
}

//= docs/daemons.md#calling-an-app
//# A call that only reads is not kept, and reads again.
#[test]
fn a_daemon_s_call_that_only_reads_or_is_of_no_turn_has_no_number() {
    let bot: DaemonName = "bot".parse().unwrap();
    let numbered = DaemonCall::new(bot.clone(), DaemonTurn::new(1, 2, 3), [4; 32]);
    let plain = of_shop().from_daemon(bot.clone(), None);
    let reads = of_shop().with_access(Access::Read);
    let reads = reads.from_daemon(bot.clone(), Some(numbered.clone()));
    let writes = of_shop().from_daemon(bot.clone(), Some(numbered.clone()));
    assert_eq!(plain.cause(), None);
    assert_eq!(reads.cause(), None);
    assert_eq!(writes.cause(), Some(&Cause::Daemon(numbered)));
    assert!(!writes.is_by_shard());
    for call in [plain, reads, writes] {
        assert_eq!(call.caller(), Caller::Daemon(bot.clone()));
        assert_eq!(call.delivery(), None);
        let command = Command::Call(call);
        let payload = command.clone().encode().unwrap();
        assert_eq!(
            Command::decode(Level::FIRST, payload.payload()),
            Ok(command)
        );
    }
}

#[test]
fn an_app_is_prepared_as_it_installs_and_once() {
    interpreting();
    let body = "echo\n# prepared once";
    let digest = Digest::component(body.as_bytes());
    assert_eq!(crate::readiness(digest), None, "not installed yet");
    let mut state = KvState::default();
    assert_eq!(
        install(&mut state, 1, version(body)),
        Outcome::Committed(Version::new(1))
    );
    let ready = Some(crate::Readiness::Ready);
    assert_eq!(crate::readiness(digest), ready, "prepared as it installs");
    let mut other = KvState::default();
    assert_eq!(
        install(&mut other, 1, version(body)),
        Outcome::Committed(Version::new(1))
    );
    let times = super::PREPARED
        .lock()
        .unwrap()
        .iter()
        .filter(|&&prepared| prepared == digest)
        .count();
    assert_eq!(times, 1, "a body the process has is prepared no more");
}

#[test]
fn a_shard_refuses_a_call_of_what_is_paused_and_tells_what_is() {
    interpreting();
    let mut state = KvState::default();
    let _installed = install(&mut state, 1, version("paused"));
    assert_eq!(state.pauses().count(), 0);
    let until = Deadline::from_millis(1 << 40);
    let pausing = format!("paused:POST+/p@{}", until.millis());
    let pause = Install::Pause {
        app: shop(),
        pausing: pausing.parse().unwrap(),
    };
    let _paused = install(&mut state, 2, pause);
    let refused = command(&mut state, 3, Command::Call(of_shop()));
    assert_eq!(refused, Outcome::Aborted(Abort::Paused(until)));
    let pauses = state.pauses_of(&shop());
    assert_eq!(pauses.at(Deadline::ZERO).count(), 1);
    assert_eq!(state.pauses().collect::<Vec<_>>(), [(&shop(), &pauses)]);
}
