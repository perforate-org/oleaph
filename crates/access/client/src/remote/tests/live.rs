//! What a node that keeps answers up to date and a leader say to each other.

use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_consensus::{Replicated, Route};
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
use oleaph_storage::{
    Access, Chance, Command, Deadline, Delivery, Draft, End, Hit, Interpreted, MessageId, Outcome,
    Prepare, Primary, Searched, Seek, Seeking, Span, TxnId, Version, WriteBatch,
};
use oleaph_watches::{Heard, Holder, Number, Placed, Reign, Word};
use proptest::prelude::*;

use super::wire::{chance, looking, sight};
use super::{Fake, NOW, ask, with_app};
use crate::fixture::call;
use crate::remote::{
    Applied, AsOf, Call, Changes, Findings, Heed, Kept, Live, MOST_LEFT, Read, Reply, Request,
    Told, Until, What, answer_indexed,
};

fn moment() -> impl Strategy<Value = Deadline> {
    any::<u64>().prop_map(Deadline::from_nanos)
}

fn read() -> impl Strategy<Value = Read> {
    prop_oneof![
        looking().prop_map(Read::Looks),
        (moment(), chance(), "[a-z]{0,4}").prop_map(|(moment, chance, key)| {
            let call = call("get", &[&key]).with_access(Access::Read);
            Read::app((moment, chance), call).unwrap()
        }),
    ]
}

fn heed() -> impl Strategy<Value = Heed> {
    let left = proptest::collection::vec(any::<u64>().prop_map(Number::new), 0..4);
    let within = any::<u32>().prop_map(|millis| Duration::from_millis(millis.into()));
    let past = prop_oneof![
        moment().prop_map(Until::Moment),
        (1_u64..).prop_map(|nanos| Until::Applied(Some(Deadline::from_nanos(nanos)))),
        Just(Until::Applied(None)),
    ];
    (any::<(u64, u64)>(), past, within, left).prop_map(|((reign, heard), until, within, left)| {
        let heard = (Reign::new(reign), Heard::new(heard));
        let heed = match until {
            Until::Moment(moment) => Heed::new(heard, moment),
            Until::Applied(began) => Heed::applied(heard, began),
        };
        heed.waiting(within).leaving(left)
    })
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

fn findings() -> impl Strategy<Value = Findings> {
    let sights = proptest::collection::vec(sight(), 0..4);
    prop_oneof![
        sights.prop_map(Findings::Sights),
        any::<u64>().prop_map(|at| Findings::Outcome(Outcome::Committed(Version::new(at)))),
    ]
}

fn told() -> impl Strategy<Value = Told> {
    let placed = [Placed::Watching, Placed::Changed, Placed::Full];
    let kept = (
        prop::sample::select(placed.to_vec()),
        prop::option::of(moment()),
        findings(),
    );
    let kept = kept.prop_map(|(at, until, findings)| {
        What::Kept(Kept {
            placed: at,
            until,
            findings,
        })
    });
    let word = (any::<u64>(), moment());
    let word = word.prop_map(|(number, moment)| Word::new(Number::new(number), moment));
    let words = proptest::collection::vec(word, 0..4);
    let applied = prop_oneof![
        any::<u64>().prop_map(|at| Applied::Through(Version::new(at))),
        moment().prop_map(Applied::Open),
    ];
    let changes = (words, any::<u64>(), moment(), applied);
    let changes = changes.prop_map(|(told, heard, quiet, once)| {
        What::Changes(Changes::new(told, Heard::new(heard), quiet).once(once))
    });
    let what = prop_oneof![kept, changes];
    (any::<u64>(), what).prop_map(|(reign, what)| Told::new(Reign::new(reign), what))
}

#[cfg(feature = "bft")]
#[test]
fn members_that_found_the_same_tell_alike_whether_they_still_watch_it() {
    let told = |reign, placed, until: u64| {
        let found = Findings::Outcome(Outcome::Committed(Version::new(4)));
        let kept = Kept::new(placed, Some(Deadline::from_millis(until)), found);
        Told::new(Reign::new(reign), What::Kept(kept)).plain()
    };
    let one = told(1, Placed::Watching, 5);
    assert_eq!(told(2, Placed::Changed, 5), one);
    assert_eq!(told(3, Placed::Full, 5), one);
    assert_ne!(told(1, Placed::Watching, 6), one, "gone by itself later");
}

proptest! {
    #[test]
    fn what_is_asked_of_a_leader_that_watches_reads_back(live in live()) {
        let request = Request::Shard(ShardId::new(3), Call::Live(Box::new(live)));
        prop_assert_eq!(Request::decode(&request.encode().unwrap()).unwrap(), request);
    }

    #[test]
    fn what_a_leader_that_watches_tells_reads_back(told in told()) {
        let reply = Reply::Told(Box::new(told));
        prop_assert_eq!(Reply::decode(&reply.encode().unwrap()).unwrap(), reply);
    }
}

#[test]
fn only_a_call_that_reads_and_may_run_again_is_kept_up_to_date() {
    let asked = |call| Read::app((Deadline::ZERO, Chance::Missing), call).is_some();
    let reads = call("get", &["a"]).with_access(Access::Read);
    assert!(asked(reads.clone()));
    assert!(!asked(call("get", &["a"])), "it may write");
    assert!(!asked(reads.clone().with_body(b"x".to_vec())), "a body");
    let once = reads.delivering(Delivery::new(MessageId::new([1; 20]), Deadline::ZERO));
    assert!(!asked(once), "it is answered once");
}

const HOLDER: Holder = Holder::new(7);

#[test]
fn a_question_gives_so_many_watches_up_and_no_more() {
    let reads_back = |count: usize| {
        let left = (1..).map(Number::new).take(count).collect();
        let heed = Heed::new((Reign::new(1), Heard::new(0)), Deadline::ZERO).leaving(left);
        let call = Call::Live(Box::new(Live::heed(HOLDER, heed)));
        let request = Request::Shard(ShardId::new(3), call);
        Request::decode(&request.encode().unwrap()).is_ok_and(|read| read == request)
    };
    assert!(reads_back(MOST_LEFT));
    assert!(!reads_back(MOST_LEFT + 1));
}

/// A read as of `millis` by the app's procedure `get` of the key `a` it has.
fn app_read(millis: u64) -> Read {
    let call = call("get", &["app/shop/a"]).with_access(Access::Read);
    Read::app((Deadline::from_millis(millis), Chance::Missing), call).unwrap()
}

#[test]
fn only_a_read_by_an_app_runs_one() {
    let runs = |live| Call::Live(Box::new(live)).runs_an_app();
    assert!(runs(Live::read(HOLDER, Number::new(1), app_read(1))));
    let looks = Read::Looks(AsOf::new(Deadline::ZERO, Vec::new()));
    assert!(!runs(Live::read(HOLDER, Number::new(1), looks)));
    let heed = Heed::new((Reign::new(1), Heard::new(0)), Deadline::ZERO);
    assert!(!runs(Live::heed(HOLDER, heed)));
}

/// Has `replica` note that its next version changes `key`.
fn notes(replica: &Fake, key: &[u8]) {
    let next = Version::new(super::applied(replica).get().saturating_add(1));
    let mut noting = { replica.watches.as_ref() }
        .and_then(|watches| watches.noting(next))
        .unwrap();
    noting.key(key);
    noting.done(Replicated::moment(replica));
}

#[test]
fn a_result_is_kept_for_calls_that_only_read_where_something_is_watched() {
    let has = |replica: &Fake, access| {
        let asked = call("kept", &["app/shop/a"]).with_access(access);
        let reply = ask(replica, Call::Propose(Command::Call(asked)));
        let Reply::Applied(Outcome::Called { reply, .. }) = reply else {
            panic!("{reply:?}");
        };
        String::from_utf8(reply.into_bytes()).unwrap()
    };
    let shop = || {
        let replica = with_app(Fake::whole(Route::Here), b"shop");
        let _wrote = replica.apply(Command::Call(call("put", &["app/shop/a"])));
        replica
    };
    let watching = shop().watching();
    assert_eq!(has(&watching, Access::Read), "made 1");
    assert_eq!(has(&watching, Access::Write), "nowhere 1");
    assert_eq!(has(&watching, Access::Read), "kept 1");
    notes(&watching, b"app/shop/a");
    let _wrote = watching.apply(Command::Call(call("put", &["app/shop/a"])));
    assert_eq!(has(&watching, Access::Read), "made 1", "read what changed");
    let none = shop();
    assert_eq!([(); 2].map(|()| has(&none, Access::Read)), ["nowhere 1"; 2]);
    let of_state = shop().watching().without_copies();
    assert_eq!(has(&of_state, Access::Read), "nowhere 1");
}

/// An index that finds what it is asked for.
#[derive(Debug)]
struct Echo;

impl Seeking for Echo {
    fn seek(&self, seek: &Seek) -> Option<Vec<Hit>> {
        Some(vec![Hit::new(Vec::new(), 0, seek.query().to_owned(), 1)])
    }
}

#[test]
fn a_call_that_only_reads_searches_the_index_of_the_node() {
    let replica = with_app(Fake::whole(Route::Here), b"shop");
    let found = |index| {
        let asked = call("find", &["tea"]).with_access(Access::Read);
        let asked = Call::Propose(Command::Call(asked));
        let reply = answer_indexed(&replica, index, asked).now_or_never();
        let Some(Reply::Applied(Outcome::Called { reply, .. })) = reply else {
            panic!("{reply:?}");
        };
        String::from_utf8(reply.into_bytes()).unwrap()
    };
    assert_eq!(found(Arc::new(Echo).into()), "tea");
    assert_eq!(found(Searched::NONE), "no index");
}

#[test]
fn an_app_reads_as_of_a_moment_that_the_shard_may_not_have_come_to() {
    let replica = with_app(Fake::whole(Route::Here), b"shop").watching();
    replica.tick(NOW + 5);
    let _wrote = replica.apply(Command::Call(call("put", &["app/shop/a"])));
    // Nothing more commits before this.
    replica.tick(NOW + 100);
    let asked = |millis| {
        let live = Live::read(HOLDER, Number::new(millis), app_read(millis));
        Call::Live(Box::new(live))
    };
    for (millis, value) in [(NOW, ""), (NOW + 50, "1")] {
        let Reply::Told(told) = ask(&replica, asked(millis)) else {
            panic!("told as of {millis}");
        };
        let (_, What::Kept(kept)) = told.into_parts() else {
            panic!("what a read comes to");
        };
        let Findings::Outcome(Outcome::Called { reply, .. }) = kept.findings else {
            panic!("{:?}", kept.findings);
        };
        let expected = format!("{value}@{millis}").into_bytes();
        assert_eq!(reply, Interpreted::Replied(expected));
    }
    let watches = replica.watches.as_ref().unwrap();
    let now = Replicated::moment(&replica);
    let reign = watches.hold(HOLDER, now);
    notes(&replica, b"app/shop/a");
    let told = watches.words(HOLDER, (reign, Heard::new(0)), now);
    assert_eq!(told.words.len(), 1, "the later one read what changes");
    let late = ask(&replica, asked(NOW + 200));
    assert!(matches!(late, Reply::Unsettled(_)), "{late:?}");

    // Without the keys of the app.
    let span = Span::new("m", End::Unbounded).unwrap();
    let shard = Shard::new(SpaceId::DEFAULT, ShardId::new(5), span, Epoch::new(1));
    let elsewhere = Fake::of(shard, Route::Here).watching();
    let refused = ask(&elsewhere, asked(NOW));
    assert!(matches!(refused, Reply::Misrouted(_)), "{refused:?}");
}

#[test]
fn who_heard_of_another_reign_is_told_at_once() {
    let replica = Fake::whole(Route::Here).watching();
    let stirred = |reign| {
        let heed = Heed::new((reign, Heard::new(0)), Deadline::ZERO);
        let live = Live::heed(HOLDER, heed.waiting(Duration::from_secs(1)));
        live.stirred(&replica).now_or_never().is_some()
    };
    assert!(stirred(Reign::new(0)));
    let heed = Heed::new((Reign::new(0), Heard::new(0)), Deadline::ZERO);
    let Reply::Told(told) = ask(&replica, Call::Live(Box::new(Live::heed(HOLDER, heed)))) else {
        panic!("told");
    };
    let (reign, _) = told.into_parts();
    assert!(!stirred(reign), "nothing changed");
}

/// What a transaction across shards, which `draft` is here, prepares.
fn prepare(number: u128, draft: Draft) -> Command {
    let part = draft.into_part(SpaceId::DEFAULT);
    let primary = Primary::new(SpaceId::DEFAULT, "b");
    let prepare = Prepare::alone(TxnId::new(number), primary, Deadline::MAX, part).unwrap();
    Command::Prepare(prepare)
}

/// What is told of all that applied on `replica`, by when those that began by
/// `past` ended.
fn all_applied(replica: &Fake, past: Option<Deadline>) -> Applied {
    let heed = Heed::applied((Reign::new(0), Heard::new(0)), past);
    let Reply::Told(told) = ask(replica, Call::Live(Box::new(Live::heed(HOLDER, heed)))) else {
        panic!("told");
    };
    let (_, What::Changes(changes)) = told.into_parts() else {
        panic!("what changed");
    };
    changes.applied
}

#[test]
fn what_applied_is_told_of_but_for_transactions_that_may_have_committed() {
    let replica = Fake::whole(Route::Here).watching();
    let put = |key: &str| WriteBatch::new().put(key, "1");
    let through = |version| Applied::Through(Version::new(version));
    let _wrote = replica.apply(Command::Kv(put("a")));
    assert_eq!(all_applied(&replica, None), through(1));
    // Once the clock went on, the moment it began at is past.
    replica.tick(NOW + 5);
    let began = Deadline::from_millis(NOW + 5);
    let mut reads = Draft::new(Version::new(1));
    reads.note_read(b"a");
    let _reading = replica.apply(prepare(2, reads));
    assert_eq!(all_applied(&replica, Some(began)), through(2), "it reads");
    let mut draft = Draft::new(Version::new(2));
    draft.put("b", "1");
    let _prepared = replica.apply(prepare(1, draft));
    replica.tick(NOW + 9);
    let _later = replica.apply(Command::Kv(put("c")));
    assert_eq!(all_applied(&replica, Some(began)), Applied::Open(began));
    // The clock of the replica itself may be behind what applied.
    assert!(replica.moment() < began);
    let latest = Deadline::from_millis(NOW + 9);
    assert_eq!(all_applied(&replica, None), Applied::Open(latest));
    let before = Deadline::from_millis(NOW + 4);
    assert_eq!(
        all_applied(&replica, Some(before)),
        through(3),
        "it began later"
    );
}
