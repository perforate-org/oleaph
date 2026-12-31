//! What a shard changed, as it is asked for and told.

use oleaph_consensus::{Error, History, NodeId, Route};
use oleaph_feed::{Act, Changes, Entry};
use oleaph_graph::Deed;
use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
use oleaph_storage::{Deadline, End, Lifetime, Span, Version};
use proptest::prelude::*;

use super::{Fake, ask, left, vertex};
use crate::remote::{Call, Reply, Request, Since};

fn moment() -> impl Strategy<Value = Deadline> {
    any::<u64>().prop_map(Deadline::from_nanos)
}

fn act() -> impl Strategy<Value = Act> {
    let bytes = || proptest::collection::vec(any::<u8>(), 0..4);
    let lifetime = prop_oneof![Just(Lifetime::Lasting), moment().prop_map(Lifetime::Until)];
    let put = (bytes(), bytes(), lifetime).prop_map(|(key, value, lifetime)| Act::Put {
        key,
        value,
        lifetime,
    });
    prop_oneof![
        put,
        bytes().prop_map(Act::Removed),
        any::<u32>().prop_map(|node| Act::Graph(Deed::Gone(vertex(2, node)))),
    ]
}

fn history() -> impl Strategy<Value = History> {
    let acts = proptest::collection::vec(act(), 0..3);
    let entry = (any::<u64>(), moment(), acts);
    let entry = entry.prop_map(|(at, moment, acts)| Entry::new(Version::new(at), moment, acts));
    let entries = proptest::collection::vec(entry, 0..3);
    prop_oneof![
        Just(History::Unkept),
        moment().prop_map(History::Forgotten),
        (any::<u64>(), entries, moment()).prop_map(|(epoch, entries, until)| {
            let span = Span::new("", End::Unbounded).unwrap();
            let (space, id) = (SpaceId::DEFAULT, ShardId::new(2));
            History::Changed {
                shard: Shard::new(space, id, span, Epoch::new(epoch)),
                changes: Changes::new(entries, until),
            }
        }),
    ]
}

proptest! {
    #[test]
    fn what_a_shard_changed_is_asked_for_and_told(
        (after, until) in (moment(), moment()),
        history in history(),
    ) {
        let asked = Request::Shard(ShardId::new(3), Call::History(Since::new(after, until)));
        prop_assert_eq!(Request::decode(&asked.encode().unwrap()), Ok(asked));
        let told = Reply::History(Box::new(history));
        prop_assert_eq!(Reply::decode(&told.encode().unwrap()), Ok(told));
    }
}

fn at(millis: u64) -> Deadline {
    Deadline::from_millis(millis)
}

/// A change at the moment `millis`.
fn change(millis: u64) -> Entry {
    let removed = Act::Removed(b"k".to_vec());
    Entry::new(Version::new(millis), at(millis), vec![removed])
}

/// A replica that knows all up to the moment 5, by when one thing changed, and
/// whose clock is at 9.
fn keeping(route: Route) -> Fake {
    let replica = Fake::new(route).keeping(Changes::new(vec![change(3)], at(5)));
    replica.tick(9);
    replica
}

/// What `replica` tells of the time from `after` to `until`.
fn told(replica: &Fake, (after, until): (u64, u64)) -> Reply {
    ask(replica, Call::History(Since::new(at(after), at(until))))
}

fn changed(entries: Vec<Entry>, until: Deadline) -> Reply {
    Reply::History(Box::new(History::Changed {
        shard: left(),
        changes: Changes::new(entries, until),
    }))
}

#[test]
fn any_replica_tells_what_it_knows() {
    let other = Route::Leader(NodeId::new(2));
    for route in [Route::Here, other] {
        let replica = keeping(route);
        let expected = changed(vec![change(3)], at(5));
        assert_eq!(told(&replica, (1, 8)), expected, "what changed");
        assert_eq!(
            told(&replica, (3, 4)),
            changed(Vec::new(), at(4)),
            "nothing"
        );
    }
    let ends = changed(Vec::new(), at(5));
    assert_eq!(told(&keeping(other), (3, 8)), ends, "that it was quiet");
    let unkept = Reply::History(Box::new(History::Unkept));
    assert_eq!(told(&Fake::new(Route::Here), (0, 8)), unkept);
}

#[test]
fn the_leader_sees_to_it_that_an_idle_shard_holds_nobody_up() {
    let leads = keeping(Route::Here);
    assert_eq!(told(&leads, (5, 8)), changed(Vec::new(), at(8)));
    let far = changed(Vec::new(), at(9).before());
    assert_eq!(told(&leads, (5, 20)), far, "as far as its clock is");
    let leader = Some(NodeId::new(2));
    let other = keeping(Route::Leader(NodeId::new(2)));
    let sent_on = crate::remote::failed(Error::NotLeader { leader });
    assert_eq!(told(&other, (5, 8)), sent_on, "it knows nothing more");
}
