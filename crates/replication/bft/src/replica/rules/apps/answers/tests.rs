use std::time::Duration;

use oleaph_codec::Reader;
use oleaph_consensus::NodeId;
use oleaph_shard::{ShardId, ShardState};
use oleaph_storage::{
    Call, Command, Deadline, OutcallId, Outcalled, Response, Unanswered, Version,
};

use super::super::super::fixture::{installed, seated, shop};
use super::{Answers, MOST, Question, Turn, given, requests, statement};
use crate::committee::Endorsement;
use crate::fixture::{DOMAIN, Tick, committee, key, tick, vouchers};
use crate::order::Order;
use crate::replica::ledger::{Ledger, Settled};
use crate::replica::pieces::Piece;
use crate::view::Time;

/// A ledger whose app awaits the answer to the request it returns.
fn asking() -> (Ledger, OutcallId) {
    let mut ledger = installed();
    let call = Call::app(shop(), b"fetch".to_vec(), Vec::new(), Vec::new());
    let _asked = ledger.apply(&tick(1, vec![Command::Call(call)]), &vouchers());
    let id = requests(ledger.kv()).next().unwrap().0;
    assert_eq!(id, OutcallId::new(Version::new(2), 0));
    (ledger, id)
}

fn ok(id: OutcallId, body: &str) -> Vec<u8> {
    let response = Response::new(200, Vec::new(), body.as_bytes().to_vec());
    given(&Question::of_shard(id), Ok(response))
}

fn at(millis: u64) -> Time {
    Time::new(millis.saturating_mul(1_000_000))
}

/// What becomes of `answer`, which `signer` signs as `node`'s, at `millis`.
fn answered(
    ledger: &mut Ledger,
    millis: u64,
    (node, signer): (u64, u64),
    answer: &[u8],
) -> Settled {
    let signature = key(signer).sign(&statement(answer, DOMAIN));
    let by = Endorsement::new(NodeId::new(node), signature);
    let order = Order::Answer(answer.to_vec(), by).encode();
    let mut settled = ledger.apply(&Tick::at(at(millis), vec![order]), &vouchers());
    settled.pop().unwrap()
}

/// What the app was told, if it was.
fn told(ledger: &Ledger) -> Option<Vec<u8>> {
    let said = ledger.kv().get(b"app/shop/said").unwrap();
    said.map(std::borrow::Cow::into_owned)
}

/// What the app is told when it got no answer for `why`.
fn untold(id: OutcallId, why: Unanswered) -> Vec<u8> {
    let (mut ledger, asked) = asking();
    assert_eq!(asked, id);
    for node in [1, 2] {
        let answer = given(&Question::of_shard(id), Err(why));
        assert_eq!(
            answered(&mut ledger, 1, (node, node), &answer),
            Settled::Answered
        );
    }
    told(&ledger).unwrap()
}

//= docs/apps.md#take-the-answer-in-another-call
//# the app gets the response that `f + 1` of them agree on
#[test]
fn an_app_is_told_what_one_more_than_the_faults_say_alike() {
    let (mut ledger, id) = asking();
    let mut say = |node, body| answered(&mut ledger, 1, (node, node), &ok(id, body));
    assert_eq!(say(3, "lie"), Settled::Answered);
    assert_eq!(say(1, "42"), Settled::Answered);
    assert_eq!(told(&ledger), None, "one each");
    let mut another = ledger.clone();
    let _second = answered(&mut another, 1, (4, 4), &ok(id, "42"));
    let _again = answered(&mut ledger, 1, (4, 4), &ok(id, "42"));
    assert_eq!(another, ledger, "every member's");
    let said = told(&ledger).unwrap();
    assert!(said.windows(2).any(|part| part == b"42"), "{said:?}");
    assert_eq!(requests(ledger.kv()).count(), 0, "awaited no more");
    let late = answered(&mut ledger, 1, (2, 2), &ok(id, "42"));
    assert!(matches!(late, Settled::Disallowed(_)), "{late:?}");
}

#[test]
fn an_answer_counts_once_and_only_a_member_s_own() {
    let (mut ledger, id) = asking();
    let answer = ok(id, "42");
    let forged = answered(&mut ledger, 1, (1, 2), &answer);
    assert!(matches!(forged, Settled::Refused(_)), "{forged:?}");
    let stranger = answered(&mut ledger, 1, (7, 7), &answer);
    assert!(matches!(stranger, Settled::Refused(_)), "{stranger:?}");
    assert_eq!(answered(&mut ledger, 1, (1, 1), &answer), Settled::Answered);
    let mut refused = |given: &[u8], node, word: &str| {
        let settled = answered(&mut ledger, 1, (node, node), given);
        let why = format!("{settled:?}");
        assert!(matches!(settled, Settled::Disallowed(_)), "{why}");
        assert!(why.contains(word), "{why}");
    };
    refused(&answer, 1, "already");
    refused(&ok(OutcallId::new(Version::new(9), 0), "42"), 2, "awaits");
    refused(b"garbage", 2, "not an answer");
    let trailing = [answer.as_slice(), b"x"].concat();
    refused(&trailing, 2, "not an answer");
    refused(&vec![0; MOST.saturating_add(1)], 2, "at most");
    assert_eq!(told(&ledger), None);
}

#[test]
fn an_app_is_told_at_once_when_no_answer_can_reach_enough() {
    let (mut ledger, id) = asking();
    for (node, body) in [(1, "a"), (2, "b"), (3, "c")] {
        let _said = answered(&mut ledger, 1, (node, node), &ok(id, body));
        assert_eq!(told(&ledger), None, "{node}: the next may agree");
    }
    let _last = answered(&mut ledger, 1, (4, 4), &ok(id, "d"));
    assert_eq!(told(&ledger), Some(untold(id, Unanswered::Disagreed)));
}

//= docs/apps.md#take-the-answer-in-another-call
//# or `Disagreed` after 30 seconds
#[test]
fn an_app_waits_for_the_silent_only_so_long() {
    let (mut ledger, id) = asking();
    assert_eq!(ledger.errand(&committee()), None, "no one answered");
    let _first = answered(&mut ledger, 5, (1, 1), &ok(id, "42"));
    let until = Deadline::from_millis(5).after(Duration::from_secs(30));
    assert_eq!(ledger.errand(&committee()), Some(until));
    let _none = ledger.apply(&Tick::at(Time::at(until.before()), Vec::new()), &vouchers());
    assert_eq!(told(&ledger), None);
    let _late = ledger.apply(&Tick::at(Time::at(until), Vec::new()), &vouchers());
    assert_eq!(told(&ledger), Some(untold(id, Unanswered::Disagreed)));
    assert_eq!(ledger.errand(&committee()), None);
}

#[test]
fn as_many_send_at_first_as_need_agree_and_the_rest_when_they_do_not() {
    let (mut ledger, id) = asking();
    let turns = |on: &Ledger| -> Vec<Option<Turn>> {
        (1..=4)
            .map(|node| {
                let asked = seated(node, |sitting| on.requests(sitting));
                asked.first().map(|(about, _, turn)| {
                    assert_eq!(*about, Question::of_shard(id));
                    *turn
                })
            })
            .collect()
    };
    // The request of version 2 begins with the third member.
    let (now, later) = (Some(Turn::Now), Some(Turn::Later));
    assert_eq!(turns(&ledger), [later, later, now, now]);
    assert!(seated(7, |sitting| ledger.requests(sitting)).is_empty());
    let _said = answered(&mut ledger, 1, (3, 3), &ok(id, "a"));
    assert_eq!(turns(&ledger), [later, later, None, now]);
    let _other = answered(&mut ledger, 1, (4, 4), &ok(id, "b"));
    assert_eq!(turns(&ledger), [now, now, None, None], "they did not agree");
}

#[test]
fn an_answer_too_long_is_given_as_too_large() {
    let id = OutcallId::new(Version::new(2), 0);
    let long = "x".repeat(MOST);
    // It names no key, as it is to an app of the shard's own.
    let mut short = vec![0; 4];
    let too_large = Outcalled::new(id, Err(Unanswered::TooLarge));
    too_large.encode(&mut short).unwrap();
    assert_eq!(
        given(&Question::of_shard(id), Err(Unanswered::TooLarge)),
        short
    );
    assert_eq!(ok(id, &long), short);
    // The body fills what the rest of the answer leaves.
    let rest = ok(id, "").len();
    let most = "x".repeat(MOST.saturating_sub(rest));
    assert_eq!(ok(id, &most).len(), MOST);
}

#[test]
fn an_answer_holds_as_many_bytes_as_it_may() {
    let (ledger, id) = asking();
    let rest = ok(id, "").len();
    let most = ok(id, &"x".repeat(MOST.saturating_sub(rest)));
    assert_eq!(most.len(), MOST);
    let on = (ledger.kv(), Deadline::from_millis(7));
    let taken = Answers::new().take(on, NodeId::new(1), &most);
    assert_eq!(taken, Ok(None));
}

#[test]
fn a_statement_is_of_its_answer_in_its_domain() {
    let one = statement(b"one", DOMAIN);
    assert_ne!(one, statement(b"two", DOMAIN));
    let elsewhere = crate::committee::Domain::new([9; 32]);
    assert_ne!(one, statement(b"one", elsewhere));
}

#[test]
fn a_ledger_resumes_with_the_answers_it_was_given() {
    let (mut ledger, id) = asking();
    let first = answered(&mut ledger, 1, (1, 1), &ok(id, "42"));
    assert_eq!(first, Settled::Answered);
    let mut resumed = Ledger::new(ShardState::default())
        .resume(ledger.encoded().stored(ledger.height()))
        .unwrap();
    assert_eq!(told(&resumed), None);
    let _second = answered(&mut resumed, 1, (2, 2), &ok(id, "42"));
    assert!(told(&resumed).is_some(), "two alike");
}

/// Answers of members 1 to 3 to the request `id` of `ledger`, two alike.
fn some(ledger: &Ledger, id: OutcallId) -> Answers {
    let mut answers = Answers::default();
    for (node, body) in [(1, "b"), (2, "a"), (3, "b")] {
        let on = (ledger.kv(), Deadline::from_millis(7));
        let taken = answers.take(on, NodeId::new(node), &ok(id, body));
        assert_eq!(taken, Ok(None));
    }
    answers
}

#[test]
fn a_server_is_told_apart_what_two_shards_ask() {
    let asked = Question::of_shard(OutcallId::new(Version::new(2), 1));
    assert_eq!(asked.name(ShardId::new(7)), "7-2.1");
    assert_eq!(asked.name(ShardId::new(8)), "8-2.1");
    assert_eq!(asked.tenant(), None);
}

#[test]
fn answers_come_back_as_they_were_cut() {
    let (ledger, id) = asking();
    let mut answers = some(&ledger, id);
    let kept = answers.clone();
    let mut own = Vec::new();
    let pieces = answers.cut(&mut own).unwrap();
    let chunks: Vec<Vec<u8>> = pieces.into_iter().filter_map(Piece::into_fresh).collect();
    assert_eq!(chunks.len(), 2, "each answer once");
    let decode = |head: &[u8], rest: &[Vec<u8>]| {
        let mut reader = Reader::new(head);
        let read = Answers::decode(&mut reader, &mut rest.iter().map(Vec::as_slice))?;
        reader.finish().map(|()| read)
    };
    assert_eq!(decode(&own, &chunks), Ok(kept));
    let mut turned = chunks.clone();
    turned.reverse();
    assert!(decode(&own, &turned).is_err(), "out of order");
    assert!(decode(&own, &chunks[..1]).is_err(), "one missing");
    // One request, until 7, with so many answers, of which one member gave
    // the first.
    let one_gave = |held: u32| {
        let count = |count: u32| count.to_le_bytes().to_vec();
        let (until, member) = (7_u64.to_le_bytes(), 1_u64.to_le_bytes());
        let [one, none] = [count(1), count(0)];
        [&one, &until[..], &count(held), &one, &member, &none].concat()
    };
    let twice = vec![chunks[0].clone(); 2];
    assert!(decode(&one_gave(1), &twice[..1]).is_ok());
    assert!(decode(&one_gave(2), &twice).is_err(), "one twice");
    let other = ok(OutcallId::new(Version::new(9), 0), "z");
    let mut mixed = vec![chunks[0].clone(), other];
    assert!(decode(&own, &mixed).is_err(), "of two requests");
    mixed.reverse();
    assert!(decode(&own, &mixed).is_err(), "of two requests");
    let mut again = Vec::new();
    let handed = answers.cut(&mut again).unwrap();
    assert!(handed.into_iter().all(|piece| piece.into_fresh().is_none()));
    assert_eq!(again, own);
}

#[test]
fn the_answers_to_more_requests_come_back_in_order() {
    let (mut ledger, first) = asking();
    let call = Call::app(shop(), b"fetch".to_vec(), Vec::new(), Vec::new());
    let _asked = ledger.apply(&tick(2, vec![Command::Call(call)]), &vouchers());
    let second = requests(ledger.kv()).last().unwrap().0;
    assert!(first < second, "another");
    let mut answers = Answers::new();
    for id in [second, first] {
        let on = (ledger.kv(), Deadline::from_millis(7));
        let taken = answers.take(on, NodeId::new(1), &ok(id, "a"));
        assert_eq!(taken, Ok(None));
    }
    let kept = answers.clone();
    let mut own = Vec::new();
    let pieces = answers.cut(&mut own).unwrap();
    let mut chunks: Vec<Vec<u8>> = pieces.into_iter().filter_map(Piece::into_fresh).collect();
    let decode = |rest: &[Vec<u8>]| {
        Answers::decode(&mut Reader::new(&own), &mut rest.iter().map(Vec::as_slice))
    };
    assert_eq!(decode(&chunks), Ok(kept));
    chunks.reverse();
    assert!(decode(&chunks).is_err(), "out of order");
}

#[test]
fn answers_no_app_awaits_are_dropped() {
    let (ledger, id) = asking();
    let mut answers = some(&ledger, id);
    let kept = answers.clone();
    answers.clear_but(ledger.kv());
    assert_eq!(answers, kept);
    answers.clear_but(installed().kv());
    assert_eq!(answers, Answers::default());
}
