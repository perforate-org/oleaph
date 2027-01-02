use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_cohort::Person;
use oleaph_cow::Id as _;
use oleaph_levels::Level;
use proptest::prelude::*;

use super::awaited::Asking;
use super::mail::{Dispatch, Mail, MailId, Mailed, Posted};
use super::message::Message;
use super::{
    Fetched, Method, Outcall, OutcallId, Outcalled, Recipient, Request, Response, Sent, Unanswered,
};
use crate::across::Deadline;
use crate::command::Command;
use crate::command::app::AppName;
use crate::command::call::{Call, Target};
use crate::outcome::Interpreted;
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

fn requests() -> impl Strategy<Value = Request> {
    (
        methods(),
        "[a-z:/.]{0,16}",
        any::<u32>(),
        headers(),
        bytes(),
    )
        .prop_map(|(method, url, limit, headers, body)| {
            Request::new(method, &url, limit)
                .with_headers(headers)
                .with_body(body)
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
                    message.stamped(&home, (Version::new(at), index), Deadline::from_millis(now))
                }
            })
        })
}

fn mails() -> impl Strategy<Value = Recipient> {
    let posted = (mail_ids(), any::<u64>());
    let stage = prop_oneof![any::<u64>().prop_map(Err), posted.prop_map(Ok::<_, u64>),];
    ("[a-z]{1,8}", requests(), stage).prop_map(|(daemon, request, stage)| {
        let mail = Mail::new(daemon.parse().unwrap(), request);
        Recipient::Daemon(match stage {
            Err(life) => mail.within(Duration::from_nanos(life)),
            Ok((id, now)) => mail.with(Posted::new(id, Deadline::from_millis(now))),
        })
    })
}

fn outcalls() -> impl Strategy<Value = Outcall> {
    (
        prop_oneof![
            requests().prop_map(Recipient::Web),
            messages(),
            mails(),
            any::<u64>().prop_map(|due| Recipient::Later(Deadline::from_millis(due))),
        ],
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

fn fetched() -> impl Strategy<Value = Fetched> {
    prop_oneof![
        (any::<u16>(), headers(), bytes())
            .prop_map(|(status, headers, body)| Ok(Response::new(status, headers, body))),
        unanswered().prop_map(Err),
    ]
}

fn mail_ids() -> impl Strategy<Value = MailId> {
    prop::array::uniform24(any::<u8>()).prop_map(MailId::from)
}

fn outcalleds() -> impl Strategy<Value = Outcalled> {
    let id = (any::<u64>(), any::<u32>())
        .prop_map(|(at, index)| OutcallId::new(Version::new(at), index));
    let replied = prop_oneof![
        bytes().prop_map(|reply| Ok(Interpreted::Replied(reply))),
        bytes().prop_map(|reply| Ok(Interpreted::Failed(reply))),
        unanswered().prop_map(Err),
    ];
    prop_oneof![
        (id.clone(), fetched()).prop_map(|(id, fetched)| Outcalled::new(id, fetched)),
        (id.clone(), replied).prop_map(|(id, replied)| Outcalled::replied(id, replied)),
        id.prop_map(Outcalled::fired),
    ]
}

proptest! {
    #[test]
    fn outcalls_round_trip(outcall in outcalls(), person in prop::option::of(bytes())) {
        let app: AppName = "shop".parse().unwrap();
        let sent = Sent::new(app, outcall);
        let sent = match person {
            Some(person) => sent.of_person(Person::named(&person)),
            None => sent,
        };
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

    #[test]
    fn what_came_of_a_mail_round_trips(id in mail_ids(), home in bytes(), came in fetched()) {
        let told = Command::Mailed(Mailed::new(id, home, came));
        let encoded = told.clone().encode().unwrap();
        prop_assert_eq!(Command::decode(Level::FIRST, encoded.payload()), Ok(told));
    }

    #[test]
    fn a_mail_shown_round_trips(
        (id, until) in (mail_ids(), any::<u64>()),
        (home, request) in (bytes(), requests()),
    ) {
        let posted = Posted::new(id, Deadline::from_millis(until));
        let mail = Mail::new("bot".parse().unwrap(), request.clone());
        prop_assert_eq!(mail.shown(home.clone()), None, "no shard keeps it");
        let shown = mail.with(posted).shown(home.clone()).unwrap();
        let mut reader = Reader::new(&shown);
        let dispatch = Dispatch::decode(&mut reader).unwrap();
        prop_assert_eq!(dispatch.into_parts(), (posted, home, request));
        prop_assert!(reader.finish().is_ok());
    }

    #[test]
    fn mails_are_found_in_the_order_of_their_ids(one in mail_ids(), other in mail_ids()) {
        prop_assert_eq!(MailId::of(one.key().as_ref()), Some(one));
        prop_assert_eq!(one.key().as_ref().cmp(other.key().as_ref()), one.cmp(&other));
    }
}

#[test]
fn methods_and_reasons_have_tags_of_their_own() {
    for (at, method) in Method::ALL.into_iter().enumerate() {
        assert_eq!(usize::from(method.tag()), at);
        assert_eq!(Method::of(method.tag()), Ok(method));
        assert_eq!(method.to_string(), method.as_str());
    }
    assert_eq!(Method::of(7), Err(DecodeError::Invalid));
    assert_eq!(Method::Patch.as_str(), "PATCH");
    let tags: Vec<u8> = Unanswered::ALL.into_iter().map(Unanswered::tag).collect();
    assert_eq!(
        tags,
        [1, 2, 3, 4, 5, 6, 10, 11, 12],
        "0 is an answer, 7 to 9 what came back"
    );
    for unanswered in Unanswered::ALL {
        assert_eq!(Unanswered::of(unanswered.tag()), Ok(unanswered));
    }
    for tag in [0, 7, 8, 9, 13] {
        assert_eq!(Unanswered::of(tag), Err(DecodeError::Invalid));
    }
}

#[test]
fn an_answer_reaches_its_handler_as_arguments() {
    let outcall = Outcall::to(
        Recipient::Web(Request::new(Method::Post, "https://x", 9)),
        b"took",
    )
    .with_prefixes(vec![b"b".to_vec(), b"a".to_vec()])
    .with_context(b"ctx".to_vec());
    let sent = Sent::new("shop".parse().unwrap(), outcall);
    let id = OutcallId::new(Version::new(7), 2);
    assert_eq!(id.to_string(), "7.2");
    let headers = vec![("etag".into(), b"1".to_vec())];
    let answered = Outcalled::new(id, Ok(Response::new(0x0102, headers, b"body".to_vec())));
    assert_eq!(answered.id(), id);
    let call = Call::answering(&answered, &sent);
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
    let none = Call::answering(&Outcalled::new(id, Err(Unanswered::Forbidden)), &sent);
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
    assert_eq!(message().delivering(), None, "not yet kept");
    let stamp = |home: &[u8], at: u64, index: u32| {
        message()
            .stamped(home, (Version::new(at), index), Deadline::from_millis(5))
            .delivering()
            .unwrap()
            .0
    };
    let first = stamp(b"a", 3, 0);
    assert_eq!(stamp(b"a", 3, 0), first, "the same on every replica");
    for other in [stamp(b"b", 3, 0), stamp(b"a", 4, 0), stamp(b"a", 3, 1)] {
        // Stamped at one moment, they differ by their ids alone.
        assert_ne!(other, first);
    }
    assert_eq!(
        first.until(),
        Deadline::from_millis(5 + 3_600_000),
        "an hour on"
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
        Call::answering(&Outcalled::replied(id, replied), &sent())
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

#[test]
fn a_timer_reaches_its_handler_with_its_context() {
    let outcall = Outcall::to(Recipient::Later(Deadline::from_millis(9)), b"rang")
        .with_context(b"ctx".to_vec());
    assert_eq!(outcall.due(), Some(Deadline::from_millis(9)));
    assert_eq!(outcall.sending(Deadline::from_millis(8)), None, "not yet");
    assert_eq!(
        outcall.sending(Deadline::from_millis(9)),
        Some(Recipient::Later(Deadline::from_millis(9)))
    );
    let web = Outcall::to(
        Recipient::Web(Request::new(Method::Get, "https://x", 1)),
        b"h",
    );
    assert!(
        matches!(web.sending(Deadline::ZERO), Some(Recipient::Web(_))),
        "a request goes whenever"
    );
    let id = OutcallId::new(Version::new(4), 1);
    let call = Call::answering(
        &Outcalled::fired(id),
        &Sent::new("shop".parse().unwrap(), outcall),
    );
    assert_eq!(call.procedure_name(), Some(&b"rang"[..]));
    assert_eq!(call.args(), [b"ctx".to_vec(), vec![9]]);
}

#[test]
fn a_delivery_that_can_never_succeed_says_why() {
    use crate::outcome::Abort;
    for (abort, why) in [
        (Abort::Expired, Some(Unanswered::Expired)),
        (Abort::Unrecalled, Some(Unanswered::Unknown)),
        (Abort::Uninstalled, Some(Unanswered::Refused)),
        (Abort::Undeclared(b"k".to_vec()), Some(Unanswered::Refused)),
        (Abort::Crowded, None),
    ] {
        assert_eq!(Unanswered::of_delivery(&abort), why, "{abort:?}");
    }
}

#[test]
fn an_app_is_told_no_body_longer_than_it_takes() {
    let request = Request::new(Method::Get, "/", 3);
    let mail = Mail::new("bot".parse().unwrap(), request);
    let answer = |body: &[u8]| Ok(Response::new(200, Vec::new(), body.to_vec()));
    let id = OutcallId::new(Version::new(7), 0);
    for (came, told) in [
        (answer(b"abc"), answer(b"abc")),
        (answer(b"abcd"), Err(Unanswered::TooLarge)),
        (Err(Unanswered::Expired), Err(Unanswered::Expired)),
    ] {
        let mailed = Mailed::new(MailId::from([1; MailId::LEN]), Vec::new(), came);
        assert_eq!(mailed.outcalled(id, &mail), Outcalled::new(id, told));
    }
}

#[test]
fn a_call_asks_models_if_any_of_its_requests_is_for_one() {
    let asks = |urls: &[&str]| {
        let mut asking = Asking::new(None);
        for url in urls {
            let request = Request::new(Method::Post, url, 1);
            assert_eq!(asking.ask(request).unwrap(), None);
        }
        asking.wanted().unwrap().asks_models()
    };
    let (web, model) = ("https://example.com/", "http://models.internal/v1/messages");
    assert!(!asks(&[web]));
    assert!(asks(&[web, model]));
}
