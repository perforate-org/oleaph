//! Calls of an app's HTTP handler.

use oleaph_codec::{DecodeError, Reader};

use super::{apply, interpreting};
use crate::command::Command;
use crate::command::call::web::Incoming;
use crate::command::call::{Call, Callee, Digest, Language};
use crate::command::card::Access;
use crate::command::install::{AppName, Install};
use crate::command::outcall::{Method, Response};
use crate::outcome::{Interpreted, Outcome};
use crate::state::KvState;
use crate::version::Version;

fn shop() -> AppName {
    "shop".parse().unwrap()
}

fn incoming(method: Method) -> Incoming {
    Incoming::new(method, "/carts/7?full=1")
        .with_headers(vec![("accept".into(), b"text/plain".to_vec())])
        .with_body(b"body".to_vec())
}

#[test]
fn a_request_round_trips_and_nothing_follows_it() {
    let asked = incoming(Method::Post);
    let bytes = asked.to_bytes().unwrap();
    assert_eq!(Incoming::from_bytes(&bytes).unwrap(), asked);
    assert_eq!(asked.method(), Method::Post);
    assert_eq!(asked.target(), "/carts/7?full=1");
    assert_eq!(asked.headers().len(), 1);
    assert_eq!(asked.body(), b"body");
    let longer = [bytes.as_slice(), &[0]].concat();
    assert!(Incoming::from_bytes(&longer).is_err(), "trailing bytes");
    assert!(Incoming::from_bytes(&[6]).is_err(), "no such method");
}

#[test]
fn a_response_round_trips_and_nothing_follows_it() {
    let response = Response::new(201, vec![("etag".into(), b"x".to_vec())], b"made".to_vec());
    let bytes = response.to_bytes().unwrap();
    assert_eq!(Response::from_bytes(&bytes).unwrap(), response);
    assert_eq!(response.status(), 201);
    assert_eq!(response.headers(), [("etag".into(), b"x".to_vec())]);
    assert_eq!(response.body(), b"made");
    let longer = [bytes.as_slice(), &[0]].concat();
    assert!(Response::from_bytes(&longer).is_err(), "trailing bytes");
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
    ] {
        assert_eq!(method.to_string().parse(), Ok(method));
    }
    assert!("OPTIONS".parse::<Method>().is_err());
    assert!("get".parse::<Method>().is_err(), "as a request line has it");
}

#[test]
fn a_get_or_head_only_reads_and_the_rest_write() {
    for (method, access) in [
        (Method::Get, Access::Read),
        (Method::Head, Access::Read),
        (Method::Post, Access::Write),
        (Method::Put, Access::Write),
        (Method::Patch, Access::Write),
        (Method::Delete, Access::Write),
    ] {
        let call = Call::web(shop(), &incoming(method)).unwrap();
        assert_eq!(call.access(), access, "{method}");
        assert_eq!(call.callee(), &Callee::Web);
        assert_eq!(call.callee().language(), Language::Wasm);
        assert_eq!(call.procedure_name(), None);
        assert_eq!(call.home(), b"app/shop/", "the whole space");
        assert_eq!(
            call.args(),
            [incoming(method).to_bytes().unwrap()],
            "the request"
        );
        let encoded = Command::Call(call.clone()).encode().unwrap();
        assert_eq!(
            Command::decode(encoded.payload()).unwrap(),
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
    // A script's call ends in no body, the script, and writing: make it
    // the handler's.
    let [.., callee, _access] = out.as_mut_slice() else {
        panic!("a call");
    };
    *callee = 3;
    let mut reader = Reader::new(&out);
    assert_eq!(Call::decode(&mut reader), Err(DecodeError::Invalid));
}

#[test]
fn a_handler_runs_the_version_installed_with_the_request() {
    interpreting();
    let mut state = KvState::default();
    let installed = state
        .apply(
            Version::new(1),
            Command::Install(Install::App {
                app: shop(),
                body: b"echo".to_vec(),
            }),
        )
        .unwrap_or_else(|never| match never {});
    assert_eq!(installed, Outcome::Committed(Version::new(1)));
    let asked = incoming(Method::Get);
    let call = Call::web(shop(), &asked).unwrap();
    assert_eq!(
        apply(&mut state, 2, call),
        Outcome::Called {
            at: Version::new(2),
            reply: Interpreted::Replied(asked.to_bytes().unwrap()),
        },
        "the handler is given the request"
    );
}
