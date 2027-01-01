//! Round trips of the binary form.

use std::collections::BTreeSet;

use proptest::prelude::*;

use oleaph_codec::DecodeError;
use oleaph_consensus::NodeId;

use super::{ACK, APPEND, Ask, SNAPSHOT, VOTE};
use crate::log::{Base, Entry, Fast, FastId, Payload, Testimony};
use crate::members::Members;
use crate::message::{Answer, Append, Disk, Message, Plea, Reach, Verdict, Voice};
use crate::position::{Incarnation, Index, Position, Term, Time};

fn payload() -> impl Strategy<Value = Payload> {
    prop_oneof![
        Just(Payload::Blank),
        prop::collection::vec(any::<u8>(), 0..40).prop_map(|bytes| Payload::Command(bytes.into())),
        prop::collection::vec(any::<u8>(), 0..40).prop_map(|bytes| Payload::Firm(bytes.into())),
        testimony().prop_map(|record| Payload::Fast(record.fast().clone())),
        (any::<u64>(), any::<u64>()).prop_map(|(gate, seq)| Payload::Drop(FastId::new(gate, seq))),
        (nodes(), nodes(), nodes()).prop_map(|(old, new, learners)| {
            Payload::Change(Members::new(old, BTreeSet::new()).towards(new, learners))
        }),
    ]
}

fn testimony() -> impl Strategy<Value = Testimony> {
    (
        any::<u64>(),
        any::<u64>(),
        prop::collection::btree_set(prop::collection::vec(any::<u8>(), 0..8), 0..4),
        prop::collection::vec(any::<u8>(), 0..16),
        any::<u64>(),
    )
        .prop_map(|(gate, seq, keys, command, term)| {
            Testimony::new(
                Fast::new(FastId::new(gate, seq), keys, command),
                Term::new(term),
            )
        })
}

fn entry() -> impl Strategy<Value = Entry> {
    (any::<u64>(), payload()).prop_map(|(term, payload)| Entry::new(Term::new(term), payload))
}

fn nodes() -> impl Strategy<Value = BTreeSet<NodeId>> {
    prop::collection::btree_set(any::<u64>().prop_map(NodeId::new), 0..4)
}

fn time() -> impl Strategy<Value = Time> {
    any::<u64>().prop_map(Time::from_millis)
}

fn incarnation() -> impl Strategy<Value = Incarnation> {
    any::<u64>().prop_map(Incarnation::new)
}

fn verdict() -> impl Strategy<Value = Verdict> {
    prop_oneof![
        Just(Verdict::Granted(Disk::Kept)),
        Just(Verdict::Granted(Disk::Lost)),
        Just(Verdict::Refused),
        Just(Verdict::Forgot(Disk::Kept)),
        Just(Verdict::Forgot(Disk::Lost))
    ]
}

fn plea() -> impl Strategy<Value = Plea> {
    prop_oneof![
        Just(Plea::Vote),
        prop::option::of(incarnation()).prop_map(Plea::Revive),
        Just(Plea::Handed),
        prop::option::of(incarnation()).prop_map(Plea::Found)
    ]
}

fn ack() -> impl Strategy<Value = Message> {
    (
        any::<u64>().prop_map(Term::new),
        any::<u64>().prop_map(Index::new).prop_flat_map(|index| {
            prop_oneof![
                Just(Answer::Holds(index)),
                Just(Answer::Lacks(index)),
                Just(Answer::Took(index))
            ]
        }),
        prop::option::of(time()),
        incarnation(),
        prop_oneof![Just(Voice::Counts), Just(Voice::Idle)],
    )
        .prop_map(|(term, answer, stamp, incarnation, voice)| Message::Ack {
            term,
            answer,
            stamp,
            incarnation,
            voice,
        })
}

fn message() -> impl Strategy<Value = Message> {
    let term = any::<u64>().prop_map(Term::new);
    let index = any::<u64>().prop_map(Index::new);
    let place = (index.clone(), term.clone()).prop_map(|(i, t)| Position::new(i, t));
    prop_oneof![
        (term.clone(), place.clone(), plea(), incarnation()).prop_map(|(term, last, plea, own)| {
            Message::RequestVote(Ask::new(term, last, plea, own))
        }),
        (term.clone(), place.clone(), plea(), incarnation())
            .prop_map(|(term, last, plea, own)| Message::PreVote(Ask::new(term, last, plea, own))),
        (
            term.clone(),
            verdict(),
            prop::collection::vec(testimony(), 0..3),
            incarnation()
        )
            .prop_map(|(term, verdict, testimony, asked)| Message::Vote {
                term,
                verdict,
                testimony,
                asked,
            }),
        (term.clone(), verdict(), incarnation(), incarnation()).prop_map(
            |(term, verdict, incarnation, asked)| Message::PreVoted {
                term,
                verdict,
                incarnation,
                asked,
            }
        ),
        term.clone().prop_map(|term| Message::Handover { term }),
        (term.clone(), incarnation())
            .prop_map(|(term, incarnation)| Message::Inquiry { term, incarnation }),
        (
            term.clone(),
            incarnation(),
            any::<u64>().prop_map(Index::new)
        )
            .prop_map(|(term, incarnation, left)| Message::Dismiss {
                term,
                incarnation,
                left
            }),
        (
            term.clone(),
            prop::collection::vec(
                (any::<u64>(), any::<u64>()).prop_map(|(gate, seq)| FastId::new(gate, seq)),
                0..4
            )
        )
            .prop_map(|(term, writes)| Message::Unheard { term, writes }),
        (
            term.clone(),
            place.clone(),
            prop::collection::vec(entry(), 0..5),
            index.clone(),
            time(),
            prop::option::of(incarnation()),
            index.clone(),
            prop_oneof![Just(Reach::End), Just(Reach::Short)]
        )
            .prop_map(
                |(term, prev, entries, commit, stamp, incarnation, everywhere, reach)| {
                    Message::Append(
                        Append::new(term, prev, entries, commit)
                            .stamped(stamp)
                            .addressed(incarnation)
                            .spread(everywhere)
                            .reaching(reach),
                    )
                }
            ),
        (term, place, prop::option::of((index, nodes(), nodes()))).prop_map(
            |(term, last, change)| Message::Snapshot {
                term,
                base: Base::new(
                    last,
                    change.map(|(at, voters, learners)| (at, Members::new(voters, learners))),
                ),
            }
        ),
        ack(),
    ]
}

proptest! {
    #[test]
    fn messages_round_trip(message in message()) {
        let mut out = Vec::new();
        message.encode(&mut out).unwrap();
        prop_assert_eq!(Message::decode(&out), Ok(message));
    }

    #[test]
    fn a_cut_message_does_not_decode(message in message(), cut in any::<prop::sample::Index>()) {
        let mut out = Vec::new();
        message.encode(&mut out).unwrap();
        let cut = cut.index(out.len());
        prop_assert_eq!(Message::decode(&out[..cut]), Err(DecodeError::Truncated));
        out.push(0);
        prop_assert_eq!(Message::decode(&out), Err(DecodeError::Trailing));
    }

    #[test]
    fn any_bytes_decode_or_fail(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
        let _decoded = Message::decode(&bytes);
    }
}

#[test]
fn unknown_tags_are_refused() {
    let mut bytes = vec![11];
    bytes.extend_from_slice(&[0; 8]);
    assert_eq!(Message::decode(&bytes), Err(DecodeError::Tag(11)), "a kind");
    let mut vote = vec![VOTE];
    vote.extend_from_slice(&[0; 8]);
    vote.push(7);
    assert_eq!(
        Message::decode(&vote),
        Err(DecodeError::Tag(7)),
        "a verdict"
    );
    let mut ack = vec![ACK];
    ack.extend_from_slice(&[0; 8]);
    ack.push(5);
    ack.extend_from_slice(&[0; 8]);
    assert_eq!(Message::decode(&ack), Err(DecodeError::Tag(5)), "an answer");
    let mut stamp = vec![ACK];
    stamp.extend_from_slice(&[0; 8]);
    stamp.push(0);
    stamp.extend_from_slice(&[0; 8]);
    stamp.push(2);
    assert_eq!(Message::decode(&stamp), Err(DecodeError::Tag(2)), "a stamp");
    let mut append = vec![APPEND];
    append.extend_from_slice(&[0; 48]);
    append.extend_from_slice(&1_u32.to_le_bytes());
    append.extend_from_slice(&[0; 8]);
    append.push(6);
    let mut addressed = vec![APPEND];
    addressed.extend_from_slice(&[0; 48]);
    addressed.push(2);
    assert_eq!(
        Message::decode(&addressed),
        Err(DecodeError::Tag(2)),
        "an incarnation"
    );
    let mut reaching = vec![APPEND];
    reaching.extend_from_slice(&[0; 49]);
    reaching.push(2);
    assert_eq!(
        Message::decode(&reaching),
        Err(DecodeError::Tag(2)),
        "a reach"
    );
    append.insert(49, 0);
    append.insert(49, 0);
    assert_eq!(
        Message::decode(&append),
        Err(DecodeError::Tag(6)),
        "a payload"
    );
    let mut snapshot = vec![SNAPSHOT];
    snapshot.extend_from_slice(&[0; 24]);
    snapshot.push(3);
    assert_eq!(
        Message::decode(&snapshot),
        Err(DecodeError::Tag(3)),
        "a snapshot's change"
    );
}

#[test]
fn a_witness_tells_of_at_most_so_many_writes() {
    let unheard = |count| Message::Unheard {
        term: Term::new(3),
        writes: (0..count).map(|seq| FastId::new(1, seq)).collect(),
    };
    let most = unheard(64);
    let mut bytes = Vec::new();
    most.encode(&mut bytes).unwrap();
    assert_eq!(Message::decode(&bytes), Ok(most), "as many as may be");
    let mut more = Vec::new();
    unheard(65).encode(&mut more).unwrap();
    assert_eq!(
        Message::decode(&more),
        Err(DecodeError::Invalid),
        "one too many"
    );
}
