//! What a node that keeps answers up to date and a leader say to each other.

use std::time::Duration;

use oleaph_shard::ShardId;
use oleaph_storage::{Access, Deadline, Delivery, MessageId};
use oleaph_watches::{Heard, Holder, Number, Placed, Reign, Word};
use proptest::prelude::*;

use super::wire::{looking, reply};
use crate::fixture::call;
use crate::remote::{Call, Changes, Heed, Kept, Live, Read, Reply, Request, Told, What};

fn moment() -> impl Strategy<Value = Deadline> {
    any::<u64>().prop_map(Deadline::from_nanos)
}

fn read() -> impl Strategy<Value = Read> {
    prop_oneof![
        looking().prop_map(Read::Looks),
        (moment(), "[a-z]{0,4}").prop_map(|(moment, key)| {
            let call = call("get", &[&key]).with_access(Access::Read);
            Read::app(moment, call).unwrap()
        }),
    ]
}

fn heed() -> impl Strategy<Value = Heed> {
    let left = proptest::collection::vec(any::<u64>().prop_map(Number::new), 0..4);
    let within = any::<u32>().prop_map(|millis| Duration::from_millis(millis.into()));
    (any::<(u64, u64)>(), moment(), within, left).prop_map(
        |((reign, heard), past, within, left)| {
            let heard = (Reign::new(reign), Heard::new(heard));
            Heed::new(heard, past).waiting(within).leaving(left)
        },
    )
}

fn live() -> impl Strategy<Value = Live> {
    let holder = || any::<u128>().prop_map(Holder::new);
    prop_oneof![
        (holder(), any::<u64>(), read()).prop_map(|(holder, number, read)| Live::read(
            holder,
            Number::new(number),
            read
        )),
        (holder(), heed()).prop_map(|(holder, heed)| Live::heed(holder, heed)),
    ]
}

fn told() -> impl Strategy<Value = Told> {
    let placed = [Placed::Watching, Placed::Changed, Placed::Full];
    let kept = (
        prop::sample::select(placed.to_vec()),
        prop::option::of(moment()),
        reply(),
    );
    let kept = kept.prop_map(|(placed, until, reply)| {
        What::Kept(Kept {
            placed,
            until,
            reply: Box::new(reply),
        })
    });
    let word = (any::<u64>(), moment());
    let word = word.prop_map(|(number, moment)| Word::new(Number::new(number), moment));
    let words = proptest::collection::vec(word, 0..4);
    let changes = (words, any::<u64>(), moment()).prop_map(|(words, heard, quiet)| {
        What::Changes(Changes {
            words,
            heard: Heard::new(heard),
            quiet,
        })
    });
    let what = prop_oneof![kept, changes];
    (any::<u64>(), what).prop_map(|(reign, what)| Told::new(Reign::new(reign), what))
}

proptest! {
    #[test]
    fn what_is_asked_of_a_leader_that_watches_reads_back(live in live()) {
        let request = Request::Shard(ShardId::new(3), Call::Live(Box::new(live)));
        prop_assert_eq!(Request::decode(&request.encode().unwrap()).unwrap(), request);
    }

    #[test]
    fn what_a_leader_that_watches_tells_reads_back(told in told()) {
        let reply = Reply::Told(told);
        prop_assert_eq!(Reply::decode(&reply.encode().unwrap()).unwrap(), reply);
    }
}

#[test]
fn a_reply_is_not_wrapped_twice() {
    let kept = |reply| {
        let kept = Kept {
            placed: Placed::Full,
            until: None,
            reply: Box::new(reply),
        };
        Reply::Told(Told::new(Reign::new(1), What::Kept(kept)))
    };
    let once = kept(Reply::NoReplica).encode().unwrap();
    assert!(Reply::decode(&once).is_ok());
    let twice = kept(kept(Reply::NoReplica)).encode().unwrap();
    assert!(Reply::decode(&twice).is_err());
}

#[test]
fn only_a_call_that_reads_and_may_run_again_is_kept_up_to_date() {
    let asked = |call| Read::app(Deadline::ZERO, call).is_some();
    let reads = call("get", &["a"]).with_access(Access::Read);
    assert!(asked(reads.clone()));
    assert!(!asked(call("get", &["a"])), "it may write");
    assert!(!asked(reads.clone().with_body(b"x".to_vec())), "a body");
    let once = reads.delivering(Delivery::new(MessageId::new([1; 20]), Deadline::ZERO));
    assert!(!asked(once), "it is answered once");
}
