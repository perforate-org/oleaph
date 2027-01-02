//! Calls of an app's HTTP handler.

use std::borrow::Cow;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cohort::{Cohort, Failing, Person, Share};
use oleaph_levels::Level;

use super::apps::{install, listing, version};
use super::{apply, interpreting};
use crate::across::{Deadline, Stamp};
use crate::command::Command;
use crate::command::app::AppName;
use crate::command::body::{Access, Digest};
use crate::command::call::{Call, Callee, Language};
use crate::command::install::{Candidate, Edition, Editions, Install, Revision, Shown};
use crate::command::kept::modules::keep as keep_module;
use crate::command::kept::shadow::{Shadowing, Trying};
use crate::command::outcall::inbound::Incoming;
use crate::command::outcall::{Method, Response};
use crate::outcome::{Abort, Interpreted, Outcome};
use crate::span::{End, Prefix, Span, Spans};
use crate::state::{KvState, Memory};
use crate::version::Version;

fn shop() -> AppName {
    "shop".parse().unwrap()
}

fn incoming(method: Method) -> Incoming {
    Incoming::new(
        method,
        "/carts/7?full=1",
        vec![("accept".into(), b"text/plain".to_vec())],
        b"body".to_vec(),
    )
}

#[test]
fn a_request_round_trips_and_nothing_follows_it() {
    let asked = incoming(Method::Post);
    let bytes = Vec::try_from(&asked).unwrap();
    assert_eq!(Incoming::try_from(bytes.as_slice()).unwrap(), asked);
    let longer = [bytes.as_slice(), &[0]].concat();
    assert!(
        Incoming::try_from(longer.as_slice()).is_err(),
        "trailing bytes"
    );
    assert!(Incoming::try_from(&[6_u8][..]).is_err(), "no such method");
    let (method, target, headers, body) = asked.into_parts();
    assert_eq!(method, Method::Post);
    assert_eq!(&*target, "/carts/7?full=1");
    assert_eq!(headers.len(), 1);
    assert_eq!(body, b"body");
}

#[test]
fn a_response_round_trips_and_nothing_follows_it() {
    let response = Response::new(201, vec![("etag".into(), b"x".to_vec())], b"made".to_vec());
    let bytes = Vec::try_from(&response).unwrap();
    assert_eq!(Response::try_from(bytes.as_slice()).unwrap(), response);
    assert_eq!(
        response.into_parts(),
        (201, vec![("etag".into(), b"x".to_vec())], b"made".to_vec())
    );
    let longer = [bytes.as_slice(), &[0]].concat();
    assert!(
        Response::try_from(longer.as_slice()).is_err(),
        "trailing bytes"
    );
}

#[test]
fn methods_read_as_they_are_written() {
    for method in [
        Method::Get,
        Method::Head,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
        Method::Query,
    ] {
        assert_eq!(method.to_string().parse(), Ok(method));
    }
    assert!("OPTIONS".parse::<Method>().is_err());
    assert!("get".parse::<Method>().is_err(), "as a request line has it");
}

#[test]
fn a_get_head_or_query_only_reads_and_the_rest_write() {
    for (method, access) in [
        (Method::Get, Access::Read),
        (Method::Head, Access::Read),
        (Method::Post, Access::Write),
        (Method::Put, Access::Write),
        (Method::Patch, Access::Write),
        (Method::Delete, Access::Write),
        (Method::Query, Access::Read),
    ] {
        let call = Call::web(shop(), &incoming(method)).unwrap();
        assert_eq!(call.access(), access, "{method}");
        assert_eq!(call.callee(), &Callee::Web);
        assert_eq!(call.callee().language(), Language::Wasm);
        assert_eq!(call.procedure_name(), None);
        assert_eq!(call.home(), b"app/shop/", "the whole area");
        assert_eq!(
            call.args(),
            [Vec::try_from(&incoming(method)).unwrap()],
            "the request"
        );
        let encoded = Command::Call(call.clone()).encode().unwrap();
        assert_eq!(
            Command::decode(Level::FIRST, encoded.payload()).unwrap(),
            Command::Call(call)
        );
    }
}

#[test]
fn only_an_app_has_a_handler() {
    let mut out = Vec::new();
    Call::new(Digest::new([1; 20]), Vec::new(), Vec::new())
        .encode(&mut out)
        .unwrap();
    // A script's call ends in no body, the script, writing, and no answers: make it
    // the handler's.
    let [.., callee, _access, _answers] = out.as_mut_slice() else {
        panic!("a call");
    };
    *callee = 3;
    let mut reader = Reader::new(&out);
    assert_eq!(Call::decode(&mut reader), Err(DecodeError::Invalid));
}

/// A shard that installed `body` as the app `shop`.
fn installed(body: &str) -> KvState {
    interpreting();
    let mut state = KvState::default();
    let installed = state
        .apply(
            Version::new(1),
            Command::Install(Install::App {
                app: shop(),
                body: body.as_bytes().to_vec(),
            }),
        )
        .unwrap_or_else(|never| match never {});
    assert_eq!(installed, Outcome::Committed(Version::new(1)));
    state
}

#[test]
fn a_handler_runs_the_version_installed_with_the_request() {
    let mut state = installed("echo");
    let call = Call::web(shop(), &incoming(Method::Get)).unwrap();
    let Outcome::Called {
        reply: Interpreted::Replied(reply),
        ..
    } = apply(&mut state, 2, call)
    else {
        panic!("no response");
    };
    assert_eq!(
        Response::try_from(reply.as_slice()).unwrap(),
        Response::new(
            200,
            vec![("accept".into(), b"text/plain".to_vec())],
            b"/carts/7?full=1body".to_vec()
        ),
        "the handler is given the request"
    );
}

#[test]
fn a_handler_that_gives_no_response_fails() {
    let mut state = installed("fail");
    let call = Call::web(shop(), &incoming(Method::Post)).unwrap();
    assert_eq!(
        apply(&mut state, 2, call),
        Outcome::Called {
            at: Stamp::new(Version::new(1), Deadline::ZERO),
            reply: Interpreted::Failed(b"failed".to_vec()),
            burned: 0
        }
    );
    let told = state.told((None, &shop()));
    let faults = told.faults().iter();
    let faults = faults.map(|fault| (fault.count(), fault.path(), fault.why()));
    assert_eq!(
        faults.collect::<Vec<_>>(),
        [(1, "/carts/7?full=1", "about to fail\nfailed")],
        "the shard tells why"
    );
    let half = state
        .split_off(b"m", Memory::default())
        .unwrap_or_else(|never| match never {});
    assert_eq!(state.told((None, &shop())).failed(), 1);
    assert_eq!(
        half.told((None, &shop())).failed(),
        0,
        "it answered nothing yet"
    );
}

#[test]
fn a_call_of_a_handler_with_no_request_fails() {
    let mut state = installed("echo");
    let asked = incoming(Method::Get);
    let whole = Call::web(shop(), &asked).unwrap();
    let mut encoded = Vec::new();
    whole.encode(&mut encoded).unwrap();
    let carried = Vec::try_from(&asked).unwrap();
    let mut places = encoded.windows(carried.len());
    let at = places.position(|bytes| bytes == carried).unwrap();
    encoded[at..at + carried.len()].fill(0xff);
    let call = Call::decode(&mut Reader::new(&encoded)).unwrap();
    assert_eq!(
        apply(&mut state, 2, call),
        Outcome::Called {
            at: Stamp::new(Version::new(1), Deadline::ZERO),
            reply: Interpreted::Failed(b"ERR the call holds no HTTP request".to_vec()),
            burned: 0
        }
    );
}

/// A shard that installed the handler `lines`, which runs the lines a
/// request carries, as the app `shop`, granted `grants`.
fn granted(grants: &str) -> KvState {
    let mut state = installed("lines");
    let granting = state
        .apply(
            Version::new(2),
            Command::Install(Install::Grants {
                app: shop(),
                grants: grants.parse().unwrap(),
            }),
        )
        .unwrap_or_else(|never| match never {});
    assert_eq!(granting, Outcome::Committed(Version::new(2)));
    state
}

/// The shard of [`installed`] `body`, which is to be replaced by the version
/// `next` that goes to `share` of the people.
fn replacing(body: &str, next: &str, share: &str) -> KvState {
    let mut state = installed(body);
    let digest = Digest::component(next.as_bytes());
    keep_module(digest, next.as_bytes().into());
    let (_, editions) = state.apps().next().unwrap();
    let mut editions = editions.clone();
    let cohort = Cohort::new(3, share.parse().unwrap());
    assert!(editions.begin(Candidate::new(digest, cohort)));
    let versions = listing(1, editions);
    let _done = state
        .apply(Version::new(2), Command::Install(versions))
        .unwrap_or_else(|never| match never {});
    state
}

/// Whether the shard's `trying` of `shadowing` was answered.
fn is_answered(state: &KvState, shadowing: &Shadowing, trying: Trying) -> bool {
    let kept = state.in_shadow(shadowing, trying).unwrap();
    let mut keys = state;
    let ran = kept.run(shadowing.call(), shadowing.at(), &mut keys);
    let ran = ran.unwrap_or_else(|never| match never {}).unwrap();
    shadowing.call().is_answered_by(&ran.into_parts().0)
}

#[test]
fn what_one_version_answered_the_next_is_tried_on() {
    let mut state = replacing("echo", "fail", "0%");
    assert!(state.shadowing().is_none(), "nothing was asked");
    let call = Call::web(shop(), &incoming(Method::Get)).unwrap();
    let call = call.told_apart([1; 16]);
    let _answered = answered(apply(&mut state, 3, call.clone()));
    let shadowing = state.shadowing().unwrap();
    assert_eq!(shadowing.call(), &call);
    assert!(is_answered(&state, &shadowing, Trying::Before));
    assert!(!is_answered(&state, &shadowing, Trying::After));
    let failing = |of: &KvState| {
        let told = of.told((None, &shop()));
        assert_eq!(told.failed(), 0, "it failed nobody");
        told.failing().map(Failing::counts)
    };
    assert_eq!(failing(&state), None, "nothing is held against it yet");
    assert!(!is_answered(&state, &shadowing, Trying::AfterForGood));
    let counts = failing(&state).unwrap().into_iter().collect::<Vec<_>>();
    assert_eq!(counts, [(Share::NOBODY, (1, 0))]);
    assert!(
        state.shadowing().is_none(),
        "what is tried is not taken again"
    );

    let gone = replacing("echo", "lines", "0%");
    assert_eq!(
        gone.in_shadow(&shadowing, Trying::Before),
        None,
        "another is"
    );
    let wider = replacing("echo", "fail", "5%");
    assert_eq!(
        wider.in_shadow(&shadowing, Trying::After),
        None,
        "some get it"
    );
}

#[test]
fn what_an_app_of_an_area_answers_is_noted_as_its_own() {
    let area = Prefix::new(b"a/");
    let within = |install| match Command::Install(install).under(&area) {
        Some(Command::Install(install)) => install,
        other => panic!("of an area: {other:?}"),
    };
    let mut state = installed("echo");
    let _echo = install(&mut state, 2, within(version("echo")));
    let digest = Digest::component(b"fail");
    keep_module(digest, b"fail".as_slice().into());
    let widen = |held: &mut KvState, at, share: &str| {
        let mut editions = Editions::new(Digest::component(b"echo"));
        let cohort = Cohort::new(3, share.parse().unwrap());
        assert!(editions.begin(Candidate::new(digest, cohort)));
        let wider = Install::Setup {
            revision: Revision::default(),
            app: shop(),
            editions,
        };
        let done = install(held, at, within(wider));
        assert_eq!(done, Outcome::Committed(Version::new(at)));
    };
    widen(&mut state, 3, "0%");
    let own = Call::web(shop(), &incoming(Method::Get)).unwrap();
    let Some(Command::Call(call)) = Command::Call(own.clone()).under(&area) else {
        panic!("a call of an app of an area");
    };
    let _own = answered(apply(&mut state, 4, own));
    assert!(state.shadowing().is_none(), "nothing replaces the shard's");
    let _theirs = answered(apply(&mut state, 5, call.clone()));
    let shadowing = state.shadowing().unwrap();
    let ran = call.clone().placed(Version::new(5), shadowing.at());
    assert_eq!(shadowing.call(), &ran, "with the number that it ran by");
    assert!(is_answered(&state, &shadowing, Trying::Before));
    assert!(!is_answered(&state, &shadowing, Trying::AfterForGood));
    let failing = |of: &KvState, place| of.told((place, &shop())).failing().map(Failing::counts);
    let in_shadow = failing(&state, Some(&area)).unwrap();
    assert_eq!(in_shadow.get(&Share::NOBODY), Some(&(1, 0)));

    widen(&mut state, 6, "50%");
    for name in 0_u8..40 {
        let call = call.clone().of_person(Some(Person::named(&[name])));
        let _answered = apply(&mut state, 7 + u64::from(name), call);
    }
    let told = state.told((Some(&area), &shop()));
    assert!((8..32).contains(&told.failed()), "{}", told.failed());
    assert_eq!(failing(&state, None), None, "none of the shard's own");
    let _gone = install(&mut state, 50, within(Install::Removal(shop())));
    assert_eq!(state.told((Some(&area), &shop())).failed(), 0);
}

#[test]
fn what_no_version_answered_the_next_is_not_tried_on() {
    for (live, path) in [("fail", "/"), ("lines", "/500")] {
        let mut state = replacing(live, "echo", "0%");
        let incoming = Incoming::new(Method::Get, path, Vec::new(), b"echo".to_vec());
        let call = Call::web(shop(), &incoming).unwrap();
        let _failed = apply(&mut state, 3, call);
        assert_eq!(state.told((None, &shop())).failed(), 1);
        assert!(state.shadowing().is_none(), "{live}");
    }
}

/// The call of `shop`'s handler with a request of `method` that carries
/// `lines`.
fn running(method: Method, lines: &str) -> Call {
    let incoming = Incoming::new(method, "/", Vec::new(), lines.as_bytes().to_vec());
    Call::web(shop(), &incoming).unwrap()
}

/// What `call` replied, as the body of its response.
fn answered(outcome: Outcome) -> Vec<u8> {
    let Outcome::Called {
        reply: Interpreted::Replied(reply),
        ..
    } = outcome
    else {
        panic!("no response: {outcome:?}");
    };
    let (_, _, body) = Response::try_from(reply.as_slice()).unwrap().into_parts();
    body
}

#[test]
fn a_handler_reaches_the_keys_its_grants_open_on_its_shard() {
    let mut state = granted("write:objects/");
    let put = running(Method::Post, "put objects/a 1");
    assert_eq!(
        apply(&mut state, 3, put.clone()),
        Outcome::Aborted(Abort::Undeclared(b"objects/a".to_vec())),
        "a request names no keys"
    );
    let opened = state.opened(&put, &Spans::from(Span::FULL)).into_owned();
    assert!(opened.declares(b"objects/a") && opened.declares(b"app/shop/x"));
    assert!(!opened.declares(b"users/a"), "no grant opens it");
    let before = put.opened(vec![b"a/".to_vec()]);
    assert!(before.declares(b"a/b"));
    assert_eq!(before.home(), b"app/shop/", "whatever is opened to it");
    assert_eq!(answered(apply(&mut state, 4, opened)), b"");
    let read = running(Method::Get, "read objects/a");
    let read = state.opened(&read, &Spans::from(Span::FULL)).into_owned();
    assert_eq!(read.access(), Access::Read, "as the request asks");
    assert_eq!(answered(apply(&mut state, 5, read)), b"1");
}

#[test]
fn what_a_handler_that_answers_a_server_error_wrote_is_dropped() {
    for (status, kept) in [
        (200, true),
        (409, true),
        (499, true),
        (500, false),
        (503, false),
        (599, false),
        (600, true),
    ] {
        let mut state = installed("lines");
        let lines = b"put app/shop/a 1".to_vec();
        let asked = Incoming::new(Method::Post, &format!("/{status}"), Vec::new(), lines);
        let Outcome::Called {
            reply: Interpreted::Replied(reply),
            ..
        } = apply(&mut state, 2, Call::web(shop(), &asked).unwrap())
        else {
            panic!("no response");
        };
        let (answered_with, _, _) = Response::try_from(reply.as_slice()).unwrap().into_parts();
        assert_eq!(answered_with, status, "the response is given either way");
        let read = running(Method::Get, "read app/shop/a");
        let held = answered(apply(&mut state, 3, read));
        assert_eq!(held == b"1", kept, "{status}");
    }
}

#[test]
fn a_handler_writes_no_key_its_grants_only_let_it_read() {
    let mut state = granted("read:objects/");
    let put = running(Method::Post, "put objects/a 1");
    let put = state.opened(&put, &Spans::from(Span::FULL)).into_owned();
    assert!(put.declares(b"objects/a"));
    assert_eq!(
        apply(&mut state, 3, put),
        Outcome::Aborted(Abort::Ungranted)
    );
}

#[test]
fn only_a_handler_is_opened_and_only_where_its_shard_holds_the_keys() {
    let state = granted("write:objects/");
    let put = running(Method::Post, "put objects/a 1");
    let left = Span::new(Vec::new(), End::Before(b"objects/b".to_vec())).unwrap();
    assert!(
        matches!(state.opened(&put, &Spans::from(&left)), Cow::Borrowed(_)),
        "objects/ lies partly on another shard"
    );
    let right = Span::new(b"objects/".to_vec(), End::Unbounded).unwrap();
    assert!(
        state
            .opened(&put, &Spans::from(&right))
            .declares(b"objects/a")
    );
    let procedure = Call::app(shop(), b"put".to_vec(), Vec::new(), Vec::new());
    assert!(
        matches!(
            state.opened(&procedure, &Spans::from(Span::FULL)),
            Cow::Borrowed(_)
        ),
        "a procedure declares what it reaches"
    );
    let ungranted = installed("lines");
    assert!(matches!(
        ungranted.opened(&put, &Spans::from(Span::FULL)),
        Cow::Borrowed(_)
    ));
}

//= docs/apps.md#try-a-version-and-go-back
//# One that does not run reads the app's real data and writes nothing
#[test]
fn a_version_beside_the_one_installed_answers_with_a_handler_that_only_reads() {
    let mut state = installed("echo");
    let tried = Install::Trial {
        app: shop(),
        body: b"set n v".to_vec(),
    };
    let taken = state
        .apply(Version::new(2), Command::Install(tried))
        .unwrap_or_else(|never| match never {});
    assert_eq!(taken, Outcome::Committed(Version::new(2)));
    let switch = Install::Switch {
        app: shop(),
        digest: Digest::component(b"lost"),
    };
    let refused = state.apply(Version::new(3), Command::Install(switch));
    assert_eq!(refused, Ok(Outcome::Aborted(Abort::Uninstalled)));
    let edition = Edition::of(Digest::component(b"set n v"));
    let beside = Shown::beside(shop(), edition);
    let call = Call::web(beside.clone(), &incoming(Method::Post)).unwrap();
    assert_eq!(call.access(), Access::Read, "whatever it is asked with");
    assert_eq!(
        (call.shown(), call.edition()),
        (Some(beside), Some(edition))
    );
    let encoded = Command::Call(call.clone()).encode().unwrap();
    assert_eq!(
        Command::decode(Level::FIRST, encoded.payload()).unwrap(),
        Command::Call(call.clone())
    );
    let digest = state
        .resolve(&call, state.now())
        .unwrap()
        .map(|kept| kept.digest());
    assert_eq!(
        digest,
        Ok(Some(Digest::component(b"set n v"))),
        "it runs that one"
    );
    let running = Call::web(shop(), &incoming(Method::Get)).unwrap();
    assert_eq!(
        state
            .resolve(&running, state.now())
            .unwrap()
            .map(|kept| kept.digest()),
        Ok(Some(Digest::component(b"echo"))),
        "and the app the one it did"
    );
    let unkept = Shown::beside(shop(), Edition::of(Digest::component(b"lost")));
    let lost = Call::web(unkept, &incoming(Method::Get)).unwrap();
    assert_eq!(
        state
            .resolve(&lost, state.now())
            .unwrap()
            .map(|kept| kept.digest()),
        Err(Abort::Uninstalled)
    );
}
