//! What a leader keeps of its log from before its snapshot, for followers
//! that are still to catch up.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use oleaph_consensus::NodeId;
use proptest::prelude::*;

use super::{Cluster, HEARTBEAT, committed_without_n3, deliver_but_to_n3, group, node};
use crate::core::arrears::{Arrears, Kept};
use crate::core::config::AWAY;
use crate::core::{Core, Event, Flow, Lot, Step, Stow, Unshelved};
use crate::log::{Base, Entry, Fast, FastId, Log, Payload};
use crate::members::Members;
use crate::message::Message;
use crate::position::{Index, Position, Term};

/// A replica's shelf, which does one job each time its core did something,
/// and now and then fails at one.
#[derive(Debug, Default)]
pub(super) struct Shelf {
    jobs: VecDeque<Stow>,
    held: BTreeMap<Lot, Arc<Log>>,
    /// How many stretches it took, and gave back.
    took: u32,
    gave: u32,
}

impl Shelf {
    /// Does its next job for `core`, then takes on what that wants done.
    fn work(&mut self, core: &mut Core) -> Option<Step> {
        let step = match self.jobs.pop_front() {
            Some(Stow::Put(name, log)) => {
                self.took = self.took.wrapping_add(1);
                let put = if self.took.is_multiple_of(7) {
                    Err(Unshelved)
                } else {
                    let _new = self.held.insert(name, log);
                    Ok(())
                };
                core.stowed(name, put);
                None
            }
            Some(Stow::Get(name)) => {
                self.gave = self.gave.wrapping_add(1);
                let log = self.held.get(&name);
                let log = log.filter(|_| !self.gave.is_multiple_of(11));
                let got = log.map(|log| log.after(log.start()).to_vec());
                Some(core.fetched(name, got.ok_or(Unshelved)))
            }
            Some(Stow::DropThrough(last)) => {
                self.held.retain(|name, _| *name > last);
                None
            }
            None => None,
        };
        self.jobs.extend(core.stows());
        step
    }
}

/// Has the shelf of `id` do a job.
pub(super) fn stow(cluster: &mut Cluster, id: NodeId) {
    let replica = cluster.replicas.get_mut(&id).unwrap();
    if let Some(step) = replica.shelf.work(&mut replica.core) {
        cluster.carry(id, step);
    }
}

/// n1 puts a snapshot in place of what it applied up to `upto`.
fn compact(cluster: &mut Cluster, upto: u64) -> Base {
    let leader = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let step = leader.compact(Index::new(upto)).unwrap();
    let base = leader.base();
    cluster.carry(node(1), step);
    base
}

/// n1 and n2 commit one more write, which n3 misses.
fn commit(cluster: &mut Cluster) {
    cluster.propose();
    for _ in 0..2 {
        deliver_but_to_n3(cluster);
        cluster.sync(node(1));
        cluster.sync(node(2));
    }
    deliver_but_to_n3(cluster);
}

/// What n1 sends n3 in the next `beats` heartbeats, which n3 answers.
fn told(cluster: &mut Cluster, beats: u64) -> Vec<Message> {
    let mut told = Vec::new();
    for _ in 0..beats {
        cluster.now = cluster.now.after(HEARTBEAT);
        let now = cluster.now;
        cluster.handle(node(1), Event::Tick(now));
        while let Some((from, to, message)) = cluster.flight.pop() {
            if to == node(3) && from == node(1) {
                told.push(message.clone());
            }
            if to != node(2) {
                cluster.handle(to, Event::Received { from, message });
                cluster.sync(node(3));
            }
        }
    }
    told
}

fn snapshots(told: &[Message]) -> Vec<Base> {
    told.iter()
        .filter_map(|message| {
            if let Message::Snapshot { base, .. } = message {
                Some(base.clone())
            } else {
                None
            }
        })
        .collect()
}

/// n3 answered once, before n1 put its snapshot in place of what it lacks.
fn behind() -> Cluster {
    let mut cluster = committed_without_n3();
    cluster.now = cluster.replicas[&node(1)].core.now;
    let leader = &cluster.replicas[&node(1)].core;
    let from = node(3);
    let message = Message::Ack {
        term: leader.term(),
        answer: crate::message::Answer::Lacks(Index::ZERO),
        stamp: Some(cluster.now),
        incarnation: cluster.replicas[&from].core.hard().incarnation(),
        voice: crate::message::Voice::Counts,
    };
    cluster.handle(node(1), Event::Received { from, message });
    cluster.flight.clear();
    cluster
}

fn holds(cluster: &Cluster) -> Index {
    cluster.replicas[&node(3)].core.log.last_index()
}

#[test]
fn a_follower_that_lags_is_sent_what_a_snapshot_took_the_place_of() {
    let mut cluster = behind();
    let _base = compact(&mut cluster, 3);
    let told = told(&mut cluster, 1);
    assert_eq!(snapshots(&told), [], "it needs none");
    assert_eq!(holds(&cluster), Index::new(3));
    let arrears = &cluster.replicas[&node(1)].core.arrears;
    assert!(arrears.after(Index::ZERO).is_none(), "nobody needs it now");
}

#[test]
fn a_leader_keeps_no_more_than_it_may() {
    let mut cluster = behind();
    cluster.flowing(Flow::FORGETTING);
    let base = compact(&mut cluster, 3);
    assert_eq!(snapshots(&told(&mut cluster, 1)), [base]);
}

#[test]
fn a_leader_keeps_nothing_for_a_follower_that_is_away() {
    let mut cluster = behind();
    let _base = compact(&mut cluster, 3);
    let leader = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    let heard = leader.now;
    leader.now = heard.after(AWAY - 1);
    drop(leader.stows());
    assert!(
        leader.arrears.after(Index::ZERO).is_some(),
        "it may be back"
    );
    leader.now = heard.after(AWAY);
    drop(leader.stows());
    assert!(leader.arrears.after(Index::ZERO).is_none());
}

/// n3 takes the image of one snapshot while the leader takes the next.
#[test]
fn a_follower_goes_on_taking_the_snapshot_it_was_offered() {
    let mut cluster = behind();
    cluster.flowing(Flow::FORGETTING);
    let first = compact(&mut cluster, 3);
    cluster.flowing(Flow::USUAL);
    let leader = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    assert!(
        !leader.awaited().contains(&first.last()),
        "it was not offered yet"
    );
    leader.offered(node(3), &first);
    assert!(leader.awaited().contains(&first.last()));
    commit(&mut cluster);
    let second = compact(&mut cluster, 4);
    assert!(
        cluster.replicas[&node(1)]
            .core
            .awaited()
            .contains(&first.last())
    );
    assert!(
        !cluster.replicas[&node(1)]
            .core
            .awaited()
            .contains(&second.last())
    );
    let told = told(&mut cluster, 3);
    assert_eq!(
        snapshots(&told),
        std::slice::from_ref(&first),
        "the one it takes"
    );
    assert_eq!(holds(&cluster), Index::new(4), "and what follows it");
    assert!(
        !cluster.replicas[&node(1)]
            .core
            .awaited()
            .contains(&first.last()),
        "it has it"
    );
}

/// Without what follows that snapshot, the leader sends the newest.
#[test]
fn a_follower_that_takes_too_long_is_sent_the_newest_snapshot() {
    let mut cluster = behind();
    cluster.flowing(Flow::FORGETTING);
    let first = compact(&mut cluster, 3);
    let leader = &mut cluster.replicas.get_mut(&node(1)).unwrap().core;
    leader.offered(node(3), &first);
    commit(&mut cluster);
    let second = compact(&mut cluster, 4);
    assert!(
        !cluster.replicas[&node(1)]
            .core
            .awaited()
            .contains(&first.last())
    );
    assert_eq!(snapshots(&told(&mut cluster, 1)), [second]);
}

/// n3 is behind by `writes` writes that n1 has on its shelf but for the last
/// few.
fn shelved(writes: u64) -> Cluster {
    let mut cluster = behind();
    cluster.flowing(Flow::USUAL.shelving(60, 100));
    for at in (4..).take(usize::try_from(writes).unwrap()) {
        commit(&mut cluster);
        let _base = compact(&mut cluster, at);
    }
    for _ in 0..writes {
        stow(&mut cluster, node(1));
    }
    cluster
}

#[test]
fn what_memory_has_no_room_for_goes_to_the_shelf_and_comes_back() {
    let mut cluster = shelved(5);
    let counts = |now: &Cluster| {
        let shelf = &now.replicas[&node(1)].shelf;
        (shelf.took, shelf.gave, shelf.held.len())
    };
    let (took, gave, _) = counts(&cluster);
    assert!(took > 0, "some went there");
    assert_eq!(gave, 0, "nothing came back yet");
    let told = told(&mut cluster, 12);
    assert_eq!(snapshots(&told), [], "it needs none");
    assert_eq!(holds(&cluster), Index::new(8), "it has it all");
    assert!(counts(&cluster).1 > 0, "some came back");
    for _ in 0..4 {
        stow(&mut cluster, node(1));
    }
    assert_eq!(counts(&cluster).2, 0, "nobody needs it now");
}

/// Without what it had on its shelf, a leader sends its snapshot.
#[test]
fn a_follower_takes_the_snapshot_where_the_shelf_lost_what_it_needs() {
    let mut cluster = shelved(5);
    cluster
        .replicas
        .get_mut(&node(1))
        .unwrap()
        .shelf
        .held
        .clear();
    let newest = cluster.replicas[&node(1)].core.base();
    let told = told(&mut cluster, 12);
    assert_eq!(snapshots(&told).first(), Some(&newest));
}

fn write(bytes: usize) -> Entry {
    Entry::new(Term::new(1), Payload::Command(vec![7; bytes].into()))
}

fn base(index: u64) -> Base {
    Base::new(Position::new(Index::new(index), Term::new(1)), None)
}

/// Arrears of `count` stretches of 116 bytes, an entry each, that a follower
/// needs whole and reads none of.
fn unread(count: u64, flow: Flow) -> (Arrears, Vec<Stow>) {
    let mut arrears = Arrears::default();
    for at in 0..count {
        arrears.take(base(at), vec![write(100)], Some(Index::ZERO), flow);
    }
    let stows = arrears.settle(Some(Index::ZERO), &[], flow);
    (arrears, stows)
}

/// What each job is, and of which stretch.
fn jobs(stows: &[Stow]) -> Vec<(char, Lot)> {
    let job = |stow: &Stow| match stow {
        Stow::Put(name, _) => ('p', *name),
        Stow::Get(name) => ('g', *name),
        Stow::DropThrough(name) => ('d', *name),
    };
    stows.iter().map(job).collect()
}

#[test]
fn what_the_shelf_took_leaves_memory_and_what_is_read_next_comes_back() {
    let flow = Flow::USUAL.shelving(100, 200);
    let (mut arrears, stows) = unread(4, flow);
    let put = jobs(&stows);
    assert_eq!(put.len(), 4, "{put:?}");
    assert!(put.iter().all(|(job, _)| *job == 'p'));
    for (_, name) in &put {
        assert!(matches!(arrears.after(Index::ZERO), Some(Kept::Here(_))));
        arrears.stowed(*name, Ok(()));
    }
    assert_eq!(
        jobs(&arrears.settle(Some(Index::ZERO), &[], flow)),
        [],
        "nothing to do"
    );
    let first = arrears.after(Index::ZERO);
    assert!(matches!(first, Some(Kept::Shelved(from)) if *from == base(0)));
    // The one read, and the next.
    let got = jobs(&arrears.settle(Some(Index::ZERO), &[Index::new(1)], flow));
    assert_eq!(got, [('g', put[1].1), ('g', put[2].1)]);
    assert_eq!(
        jobs(&arrears.settle(Some(Index::ZERO), &[Index::new(1)], flow)),
        [],
        "once"
    );
    arrears.fetched(put[1].1, Some(vec![write(100)]));
    let Some(Kept::Here(log)) = arrears.after(Index::new(1)) else {
        panic!("it is back")
    };
    assert_eq!(log.after(Index::new(1)), [write(100)]);
    // The first two are not needed any more.
    let next = jobs(&arrears.settle(Some(Index::new(2)), &[Index::new(2)], flow));
    assert_eq!(next, [('d', put[1].1), ('g', put[3].1)]);
    assert!(arrears.after(Index::new(1)).is_none());
}

#[test]
fn a_stretch_that_comes_back_other_than_it_went_is_lost_with_all_before_it() {
    for back in [None, Some(Vec::new()), Some(vec![write(1), write(1)])] {
        let flow = Flow::USUAL.shelving(100, 0);
        let (mut arrears, stows) = unread(4, flow);
        let names: Vec<Lot> = jobs(&stows).into_iter().map(|(_, name)| name).collect();
        for name in &names {
            arrears.stowed(*name, Ok(()));
        }
        drop(arrears.settle(Some(Index::ZERO), &[], flow));
        let _gets = arrears.settle(Some(Index::ZERO), &[Index::new(1)], flow);
        arrears.fetched(names[1], back);
        assert!(arrears.after(Index::new(1)).is_none());
        assert!(arrears.after(Index::new(2)).is_some());
        let next = arrears.settle(Some(Index::ZERO), &[], flow);
        assert_eq!(jobs(&next), [('d', names[1])]);
    }
}

#[test]
fn stretches_go_to_the_shelf_whole_once_they_take_more_than_may_stay() {
    let puts = |count, flow| jobs(&unread(count, flow).1).len();
    assert_eq!(puts(4, Flow::USUAL.shelving(100, 464)), 0, "all may stay");
    assert_eq!(puts(4, Flow::USUAL.shelving(100, 463)), 4);
    assert_eq!(puts(4, Flow::USUAL.shelving(232, 0)), 2, "two in each");
    assert_eq!(puts(3, Flow::USUAL.shelving(232, 0)), 1, "more may come");
    let mut at_once = Arrears::default();
    let (flow, entries) = (Flow::USUAL.shelving(100, 0), vec![write(100); 4]);
    at_once.take(base(0), entries, Some(Index::ZERO), flow);
    let stows = at_once.settle(Some(Index::ZERO), &[], flow);
    assert_eq!(jobs(&stows).len(), 4);
}

/// What a leader reads back from its shelf may be in memory, for one that is
/// behind and the next stretch, before more than that goes there.
#[test]
fn a_leader_keeps_a_few_stretches_in_memory_by_default() {
    let usual = Flow::USUAL;
    let few = usual.lot().saturating_mul(4);
    assert!((few..usual.behind()).contains(&usual.resident()));
}

#[test]
fn what_no_shelf_takes_stays_in_memory_as_far_as_it_may() {
    let flow = Flow::USUAL.shelving(100, 200);
    let (mut arrears, stows) = unread(4, flow);
    for (_, name) in jobs(&stows) {
        arrears.stowed(name, Err(Unshelved));
    }
    assert_eq!(
        jobs(&arrears.settle(Some(Index::ZERO), &[], flow)),
        [],
        "it asks no more"
    );
    assert!(matches!(arrears.after(Index::ZERO), Some(Kept::Here(_))));
    drop(arrears.settle(Some(Index::ZERO), &[], flow.keeping(464)));
    assert!(arrears.after(Index::ZERO).is_some(), "as much as it may");
    drop(arrears.settle(Some(Index::ZERO), &[], flow.keeping(463)));
    assert!(arrears.is_empty(), "more than it may");
    // It tries the shelf again for the next.
    arrears.take(base(4), vec![write(300)], Some(Index::new(4)), flow);
    assert_eq!(
        jobs(&arrears.settle(Some(Index::new(4)), &[], flow)).len(),
        1
    );
}

#[test]
fn more_than_may_stay_goes_to_the_shelf_if_that_keeps_up() {
    let flow = Flow::USUAL.shelving(100, 200).keeping(232);
    let (mut arrears, stows) = unread(4, flow);
    assert_eq!(jobs(&stows).len(), 4, "464 bytes at once");
    drop(arrears.settle(Some(Index::ZERO), &[], flow));
    assert!(matches!(arrears.after(Index::ZERO), Some(Kept::Here(_))));
    let mut slow = unread(4, flow).0;
    // As much as may stay is on its way yet, and no more.
    for (_, name) in jobs(&stows).into_iter().take(2) {
        arrears.stowed(name, Ok(()));
    }
    for either in [&mut arrears, &mut slow] {
        either.take(base(4), vec![write(100)], Some(Index::ZERO), flow);
        drop(either.settle(Some(Index::ZERO), &[], flow));
    }
    assert!(arrears.after(Index::ZERO).is_some());
    assert!(slow.after(Index::ZERO).is_none(), "it does not keep up");
    assert!(slow.after(Index::new(4)).is_some());
}

proptest! {
    /// Cut where they may be, the stretches together are what went in, and
    /// each starts where a snapshot of the log up to there would end.
    #[test]
    fn stretches_are_the_log_cut_where_it_may_end(
        kinds in proptest::collection::vec(0_u8..8, 1..40),
        lot in 1_usize..200,
    ) {
        let mut term = 1_u64;
        let entries: Vec<Entry> = kinds
            .iter()
            .flat_map(|kind| {
                let payload = match kind {
                    0 => { term = term.saturating_add(1); Payload::Blank }
                    1 => Payload::Change(Members::new(group(u64::try_from(kinds.len()).unwrap()), BTreeSet::new())),
                    size => Payload::Command(vec![1; usize::from(*size) * 9].into()),
                };
                // What a leader takes back goes before its first entry.
                let back = if *kind == 0 { 0..term.min(4) } else { 0..0 };
                let back = back.map(move |write| {
                    Payload::Fast(Fast::new(FastId::new(term, write), [vec![1]], vec![7; 9]))
                });
                let all = back.chain([payload]).collect::<Vec<_>>().into_iter();
                all.map(move |one| Entry::new(Term::new(term), one))
            })
            .collect();
        let whole = Log::new(base(3), entries.clone());
        let mut arrears = Arrears::default();
        let flow = Flow::USUAL.shelving(lot, usize::MAX);
        arrears.take(base(3), entries.clone(), Some(Index::new(3)), flow);
        let (mut joined, mut after) = (Vec::new(), Index::new(3));
        while let Some(Kept::Here(log)) = arrears.after(after) {
            prop_assert_eq!(log.start(), after);
            let mut cut = Log::new(base(3), entries.clone());
            if after > Index::new(3) {
                prop_assert!(whole.may_end(after));
                prop_assert!(cut.compact(after).is_some());
            }
            prop_assert_eq!(log.snapshot(), cut.snapshot());
            joined.extend_from_slice(log.after(after));
            after = log.last_index();
        }
        prop_assert_eq!(joined, entries);
    }
}
