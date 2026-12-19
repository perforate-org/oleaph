use oleaph_codec::{DecodeError, Reader};
use proptest::prelude::*;

use super::message::{Delivery, Message, MessageId, Received};
use super::{
    Method, Outcall, OutcallId, Outcalled, Recipient, Request, Response, Sent, Unanswered,
};
use crate::across::Deadline;
use crate::command::call::{Call, Target};
use crate::outcome::{Abort, Interpreted};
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

fn requests() -> impl Strategy<Value = Recipient> {
    (
        methods(),
        "[a-z:/.]{0,16}",
        any::<u32>(),
        headers(),
        bytes(),
    )
        .prop_map(|(method, url, limit, headers, body)| {
            Recipient::Web(
                Request::new(method, &url, limit)
                    .with_headers(headers)
                    .with_body(body),
            )
        })
}

fn messages() -> impl Strategy<Value = Recipient> {
    (
        "[a-z]{1,8}",
        bytes(),
        prop::collection::vec(bytes(), 0..3),
        prop::collection::vec(bytes(), 0..3),
        prop::option::of((bytes(), any::<u64>(), any::<u32>(), any::<u64>())),
    )
        .prop_map(|(app, procedure, prefixes, args, stamp)| {
            let message = Message::new(app.parse().unwrap(), &procedure, prefixes, args);
            Recipient::App(match stamp {
                None => message,
                Some((home, at, index, now)) => {
                    message.stamped(&home, (Version::new(at), index), Deadline::new(now))
                }
            })
        })
}

fn outcalls() -> impl Strategy<Value = Outcall> {
    (
        prop_oneof![requests(), messages()],
        "[a-z]{1,8}",
        prop::collection::vec(bytes(), 0..3),
        bytes(),
    )
        .prop_map(|(to, handler, prefixes, context)| {
            Outcall::to(to, handler.as_bytes())
                .with_prefixes(prefixes)
                .with_context(context)
        })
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
    let replied = prop_oneof![
        bytes().prop_map(|reply| Ok(Interpreted::Replied(reply))),
        bytes().prop_map(|reply| Ok(Interpreted::Failed(reply))),
        unanswered().prop_map(Err),
    ];
    prop_oneof![
        (id.clone(), fetched).prop_map(|(id, fetched)| Outcalled::new(id, fetched)),
        (id, replied).prop_map(|(id, replied)| Outcalled::replied(id, replied)),
    ]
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
    assert_eq!(Unanswered::of(7), Err(DecodeError::Invalid));
}

#[test]
fn an_answer_reaches_its_handler_as_arguments() {
    let outcall = Outcall::new(Method::Post, "https://x", 9, b"took")
        .with_prefixes(vec![b"b".to_vec(), b"a".to_vec()])
        .with_context(b"ctx".to_vec());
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
    let outcall = Request::new(Method::Post, "https://api.example.com/pay", 64)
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

#[test]
fn a_message_is_stamped_with_an_id_of_its_own_and_its_moment() {
    let message = || Message::new("cart".parse().unwrap(), b"add", Vec::new(), Vec::new());
    assert_eq!(message().delivery(), None, "not yet kept");
    let stamp = |home: &[u8], at: u64, index: u32| {
        message()
            .stamped(home, (Version::new(at), index), Deadline::new(5))
            .delivery()
            .unwrap()
    };
    let first = stamp(b"a", 3, 0);
    let life = u64::try_from(super::message::LIFE.as_millis()).unwrap();
    assert_eq!(first.until(), Deadline::new(5 + life));
    assert_eq!(stamp(b"a", 3, 0), first, "the same on every replica");
    for other in [stamp(b"b", 3, 0), stamp(b"a", 4, 0), stamp(b"a", 3, 1)] {
        assert_ne!(other.id(), first.id());
    }
}

#[test]
fn messages_taken_split_by_their_calls_and_round_trip() {
    let mut received = Received::EMPTY;
    let delivery = |id: u8| Delivery::new(MessageId::new([id; 20]), Deadline::new(9));
    received.took(
        delivery(2),
        (b"z".to_vec(), Version::new(4)),
        Interpreted::Failed(b"no".to_vec()),
    );
    received.took(
        delivery(1),
        (b"a".to_vec(), Version::new(3)),
        Interpreted::Replied(b"ok".to_vec()),
    );
    let mut out = Vec::new();
    received.encode(&mut out).unwrap();
    assert_eq!(
        Received::decode(&mut Reader::new(&out)),
        Ok(received.clone())
    );
    let mut one = Received::EMPTY;
    one.took(
        delivery(1),
        (b"a".to_vec(), Version::new(3)),
        Interpreted::Replied(b"ok".to_vec()),
    );
    let mut single = Vec::new();
    one.encode(&mut single).unwrap();
    let entry = &single[4..];
    let twice = [&2_u32.to_le_bytes(), entry, entry].concat();
    assert_eq!(
        Received::decode(&mut Reader::new(&twice)),
        Err(DecodeError::Invalid),
        "an id twice"
    );
    let mut low = received.clone();
    let mut high = low.split_off(b"m");
    let replied = Some((Version::new(3), Interpreted::Replied(b"ok".to_vec())));
    assert_eq!(low.admit(delivery(1), Deadline::new(0)), Ok(replied));
    assert_eq!(low.admit(delivery(2), Deadline::new(0)), Ok(None));
    assert_eq!(
        high.admit(delivery(2), Deadline::new(9)),
        Ok(Some((Version::new(4), Interpreted::Failed(b"no".to_vec()))))
    );
    assert_eq!(
        high.admit(delivery(2), Deadline::new(10)),
        Err(Abort::Expired)
    );
}

#[test]
fn a_reply_reaches_its_handler_as_arguments() {
    let outcall = Outcall::to(
        Recipient::App(Message::new(
            "cart".parse().unwrap(),
            b"add",
            Vec::new(),
            Vec::new(),
        )),
        b"added",
    )
    .with_context(b"ctx".to_vec());
    let sent = || Sent::new("shop".parse().unwrap(), outcall.clone());
    let id = OutcallId::new(Version::new(3), 0);
    let args = |replied| {
        Call::answering(&Outcalled::replied(id, replied), sent())
            .args()
            .to_vec()
    };
    assert_eq!(
        args(Ok(Interpreted::Replied(b"ok".to_vec()))),
        [b"ctx".to_vec(), vec![7], b"ok".to_vec()]
    );
    assert_eq!(
        args(Ok(Interpreted::Failed(b"no".to_vec()))),
        [b"ctx".to_vec(), vec![8], b"no".to_vec()]
    );
    assert_eq!(args(Err(Unanswered::Expired)), [b"ctx".to_vec(), vec![6]]);
}
