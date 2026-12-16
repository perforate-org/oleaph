use oleaph_codec::{DecodeError, Reader};
use proptest::prelude::*;

use super::{Method, Outcall, OutcallId, Outcalled, Response, Sent, Unanswered};
use crate::command::call::{Call, Target};
use crate::version::Version;

fn methods() -> impl Strategy<Value = Method> {
    prop::sample::select(Method::ALL.to_vec())
}

fn bytes() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..8)
}

fn headers() -> impl Strategy<Value = Vec<(Box<str>, Vec<u8>)>> {
    prop::collection::vec(
        ("[a-z-]{1,8}".prop_map(String::into_boxed_str), bytes()),
        0..3,
    )
}

fn outcalls() -> impl Strategy<Value = Outcall> {
    (
        methods(),
        "[a-z:/.]{0,16}",
        any::<u32>(),
        "[a-z]{1,8}",
        headers(),
        bytes(),
        prop::collection::vec(bytes(), 0..3),
        bytes(),
    )
        .prop_map(
            |(method, url, limit, handler, headers, body, prefixes, context)| {
                Outcall::new(method, &url, limit, handler.as_bytes())
                    .with_headers(headers)
                    .with_body(body)
                    .with_prefixes(prefixes)
                    .with_context(context)
            },
        )
}

fn unanswered() -> impl Strategy<Value = Unanswered> {
    prop::sample::select(Unanswered::ALL.to_vec())
}

fn outcalleds() -> impl Strategy<Value = Outcalled> {
    let id = (any::<u64>(), any::<u32>())
        .prop_map(|(at, index)| OutcallId::new(Version::new(at), index));
    let fetched = prop_oneof![
        (any::<u16>(), headers(), bytes())
            .prop_map(|(status, headers, body)| Ok(Response::new(status, headers, body))),
        unanswered().prop_map(Err),
    ];
    (id, fetched).prop_map(|(id, fetched)| Outcalled::new(id, fetched))
}

proptest! {
    #[test]
    fn outcalls_round_trip(outcall in outcalls()) {
        let sent = Sent::new("shop".parse().unwrap(), outcall);
        let mut out = Vec::new();
        sent.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        prop_assert_eq!(Sent::decode(&mut reader), Ok(sent));
        prop_assert!(reader.finish().is_ok());
    }

    #[test]
    fn answers_round_trip(outcalled in outcalleds()) {
        let mut out = Vec::new();
        outcalled.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        prop_assert_eq!(Outcalled::decode(&mut reader), Ok(outcalled));
        prop_assert!(reader.finish().is_ok());
    }
}

#[test]
fn methods_and_reasons_have_tags_of_their_own() {
    for (at, method) in Method::ALL.into_iter().enumerate() {
        assert_eq!(usize::from(method.tag()), at);
        assert_eq!(Method::of(method.tag()), Ok(method));
        assert_eq!(method.to_string(), method.as_str());
    }
    assert_eq!(Method::of(6), Err(DecodeError::Invalid));
    assert_eq!(Method::Patch.as_str(), "PATCH");
    for (at, unanswered) in Unanswered::ALL.into_iter().enumerate() {
        assert_eq!(usize::from(unanswered.tag()), at + 1, "0 is an answer");
        assert_eq!(Unanswered::of(unanswered.tag()), Ok(unanswered));
    }
    assert_eq!(Unanswered::of(0), Err(DecodeError::Invalid));
    assert_eq!(Unanswered::of(5), Err(DecodeError::Invalid));
}

#[test]
fn an_answer_reaches_its_handler_as_arguments() {
    let outcall = Outcall::new(Method::Post, "https://x", 9, b"took")
        .with_prefixes(vec![b"b".to_vec(), b"a".to_vec()])
        .with_context(b"ctx".to_vec());
    assert_eq!(outcall.home(), Some(&b"a"[..]), "the least prefix");
    assert_eq!(Outcall::new(Method::Get, "", 0, b"h").home(), None);
    let sent = Sent::new("shop".parse().unwrap(), outcall);
    let id = OutcallId::new(Version::new(7), 2);
    assert_eq!(id.to_string(), "7.2");
    let headers = vec![("etag".into(), b"1".to_vec())];
    let answered = Outcalled::new(id, Ok(Response::new(0x0102, headers, b"body".to_vec())));
    assert_eq!(answered.id(), id);
    let call = Call::answering(&answered, sent.clone());
    assert_eq!(call.procedure_name(), Some(&b"took"[..]));
    assert_eq!(call.target(), &Target::App("shop".parse().unwrap()));
    assert_eq!(
        call.args(),
        [
            b"ctx".to_vec(),
            vec![0, 1, 2],
            b"body".to_vec(),
            b"etag".to_vec(),
            b"1".to_vec()
        ]
    );
    let none = Call::answering(&Outcalled::new(id, Err(Unanswered::Forbidden)), sent);
    assert_eq!(none.args(), [b"ctx".to_vec(), vec![2]]);
}

#[test]
fn an_outcall_says_what_it_asks_for() {
    let outcall = Outcall::new(Method::Post, "https://api.example.com/pay", 64, b"paid")
        .with_headers(vec![("content-type".into(), b"text/plain".to_vec())])
        .with_body(b"7 coins".to_vec());
    assert_eq!(outcall.method(), Method::Post);
    assert_eq!(outcall.url(), "https://api.example.com/pay");
    assert_eq!(
        outcall.headers(),
        [("content-type".into(), b"text/plain".to_vec())]
    );
    assert_eq!(outcall.body(), b"7 coins");
    assert_eq!(outcall.limit(), 64);
}
