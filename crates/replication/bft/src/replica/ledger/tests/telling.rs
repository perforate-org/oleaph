//! What a ledger tells whoever keeps answers up to date of its heights.

use std::ops::Bound;

use oleaph_feed::{Followed, Followers, Following};
use oleaph_graph::{Roster, Spot, Vgp};
use oleaph_shard::{Epoch, ShardId, ShardState, Split};
use oleaph_storage::{Deadline, Witness as _};
use oleaph_watches::{Heard, Holder, Number, Placed, Recorder, Reign, Seen, Watches};
use proptest::prelude::*;

use super::super::parted::part;
use super::super::telling::Stood;
use super::rehearsals::rehearsed;
use super::threads::{Ask, ask, block, ledger};
use super::{
    Command, Ledger, Settled, Tick, WriteBatch, add_vertex, ingress, order, put, vouchers,
};
use crate::replica::rules::fixture::{controlled, install};

/// A node that keeps answers up to date.
const NODE: Holder = Holder::new(7);

/// Has `watches` watch what `looks` records, read off `ledger` as it is.
fn watch(ledger: &Ledger, watches: &Watches, number: u64, looks: impl FnOnce(&Recorder)) -> Reign {
    let reign = watches.hold(NODE, Deadline::ZERO);
    let recorder = Recorder::default();
    looks(&recorder);
    let at = ledger.kv().version();
    let looked = (Number::new(number), recorder.recorded().reads);
    let placed = watches.place((NODE, reign), looked, &Seen::new(at, at, |_| false));
    assert_eq!(placed, Placed::Watching);
    reign
}

/// The numbers of what changed of `reign`, and since when at the earliest;
/// `None` when it is over.
fn told(watches: &Watches, reign: Reign) -> Option<Vec<(u64, Deadline)>> {
    let words = watches.words(NODE, (reign, Heard::default()), Deadline::ZERO);
    let each = words.words.iter();
    let each = each.map(|word| (word.number.get(), word.moment));
    (words.reign == reign).then(|| each.collect())
}

/// An ingress of `nonce` that writes `key`.
fn write(key: &str, nonce: u8) -> Vec<u8> {
    let command = Command::Kv(WriteBatch::new().put(key, [nonce])).encode();
    let command = command.unwrap().payload().to_vec();
    order(&ingress(9_000_000, nonce, command))
}

/// Runs `tick`, and leaves the state without a name.
fn pass(ledger: &mut Ledger, tick: &Tick) -> Vec<Settled> {
    let ran = ledger.pass(tick.time(), tick.commands(), &vouchers());
    ran.unwrap()
}

/// Runs `commands` at `nanos`, and has `watches` tell of it.
fn run(ledger: &mut Ledger, watches: &Watches, (nanos, commands): (u64, Vec<Vec<u8>>)) {
    let stood = Stood::of(ledger);
    let tick = Tick::at(super::Time::new(nanos), commands);
    let settled = pass(ledger, &tick);
    let applied = |one: &Settled| matches!(one, Settled::Applied(_));
    assert!(settled.iter().all(applied), "{settled:?}");
    stood.announce(ledger, watches);
    ledger.name().unwrap();
}

#[test]
fn a_height_tells_once_of_all_that_its_commands_wrote() {
    let mut ledger = Ledger::new(ShardState::default());
    let watches = Watches::default();
    let mut reign = Reign::new(0);
    for (number, key) in [(1, "a"), (2, "b"), (3, "c")] {
        reign = watch(&ledger, &watches, number, |looks| looks.key(key.as_bytes()));
    }
    let writes = vec![write("a", 1), write("c", 2), write("a", 3)];
    run(&mut ledger, &watches, (5_000_000, writes));
    let at = Deadline::from_millis(5);
    assert_eq!(told(&watches, reign), Some(vec![(1, at), (3, at)]));
    run(&mut ledger, &watches, (6_000_000, vec![write("a", 4)]));
    assert_eq!(told(&watches, reign).unwrap().len(), 2, "once");
    run(&mut ledger, &watches, (7_000_000, vec![]));
    assert_eq!(told(&watches, reign).unwrap().len(), 2, "nothing");
}

#[test]
fn a_height_tells_of_the_vertices_that_it_changed() {
    let mut ledger = Ledger::new(ShardState::default());
    let watches = Watches::default();
    let mut reign = Reign::new(0);
    for (number, vgp) in [(1, 3), (2, 4)] {
        let vgp = Vgp::new(vgp);
        reign = watch(&ledger, &watches, number, |looks| {
            looks.spots(Spot::counted_by(&Roster::new(None, vgp..=vgp, 9)));
        });
    }
    run(&mut ledger, &watches, (0, vec![add_vertex(4, 1)]));
    let numbers = told(&watches, reign).unwrap();
    assert_eq!(numbers.iter().map(|one| one.0).collect::<Vec<_>>(), [2]);
}

#[test]
fn a_ledger_watches_nothing_any_more_once_its_apps_or_its_keys_go() {
    let mut ledger = controlled(Ledger::new(ShardState::default()));
    let watches = Watches::default();
    let placed = |now: &Ledger| watch(now, &watches, 1, |looks| looks.key(b"a"));
    let reign = placed(&ledger);
    let install = install().encode().unwrap().payload().to_vec();
    let install = order(&ingress(1, 9, install));
    run(&mut ledger, &watches, (0, vec![install]));
    assert_eq!(told(&watches, reign), None, "an app may be another");
    let again = placed(&ledger);
    run(&mut ledger, &watches, (0, vec![put("b", "1")]));
    assert_eq!(told(&watches, again), Some(vec![]), "of that height alone");
    let stood = Stood::of(&ledger);
    let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
    let mut touched = std::mem::take(&mut ledger.touched);
    let right = part(&mut ledger.state, &mut touched, &split);
    ledger.touched = touched;
    assert!(right.unwrap().is_some());
    stood.announce(&ledger, &watches);
    assert_eq!(told(&watches, again), None, "a split");
}

#[test]
fn a_follower_takes_what_each_height_wrote_and_starts_over_after_a_split() {
    let mut ledger = Ledger::new(ShardState::default());
    let mut followers = Followers::default();
    let mut take = |now: &Ledger, stood: &Stood| {
        stood.tell(now, &mut followers);
        followers.take(Following::Keys, now.state())
    };
    let mut stood = Stood::of(&ledger);
    assert_eq!(take(&ledger, &stood), Followed::Everything);
    let blocks = [vec![write("a", 1), write("c", 2)], vec![write("b", 3)]];
    for (nanos, (block, wrote)) in (1..).zip(blocks.into_iter().zip([&["a", "c"][..], &["b"]])) {
        stood = Stood::of(&ledger);
        let _settled = pass(&mut ledger, &Tick::at(super::Time::new(nanos), block));
        let wrote = wrote.iter().map(|key| key.as_bytes().to_vec()).collect();
        assert_eq!(take(&ledger, &stood), Followed::Keys(wrote));
        ledger.name().unwrap();
    }
    let split = Split::new("b", ShardId::new(2), Epoch::ZERO);
    let mut touched = std::mem::take(&mut ledger.touched);
    let right = part(&mut ledger.state, &mut touched, &split);
    assert!(right.unwrap().is_some());
    assert_eq!(take(&ledger, &stood), Followed::Everything);
}

/// What `ledger` holds at each key that commands of the tests write.
fn values(ledger: &Ledger) -> Vec<Option<Vec<u8>>> {
    let value = |key: u8| ledger.kv().get(&[key]).unwrap().map(|value| value.to_vec());
    (0..=u8::MAX).map(value).collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    /// Whether it ran a height itself, or took what a copy that ran ahead
    /// came to.
    #[test]
    fn a_ledger_tells_of_every_key_that_reads_otherwise(
        blocks in proptest::collection::vec(proptest::collection::vec(ask(), 0..12), 1..10),
        far in 1..4_usize,
        copied in any::<bool>(),
    ) {
        let mut ledger = ledger(4096);
        let watches = Watches::default();
        let mut nonce = 0;
        let ticks: Vec<Tick> = blocks.iter().map(|asks| {
            let asks: &[Ask] = asks;
            block(asks, (0, &mut nonce))
        }).collect();
        for some in ticks.chunks(far) {
            let mut ahead = rehearsed(&ledger, some).into_iter();
            for tick in some {
                let before = values(&ledger);
                let mut reign = Reign::new(0);
                for key in 0..=u8::MAX {
                    reign = watch(&ledger, &watches, key.into(), |looks| looks.key(&[key]));
                }
                let all = watch(&ledger, &watches, 256, |looks| {
                    looks.keys(Bound::Unbounded, Bound::Unbounded);
                });
                prop_assert_eq!(reign, all);
                let stood = Stood::of(&ledger);
                if copied {
                    let ran = ahead.next().unwrap().adopted_by(&mut ledger).unwrap();
                    prop_assert!(ran.is_some());
                } else {
                    let _settled = pass(&mut ledger, tick);
                }
                stood.announce(&ledger, &watches);
                ledger.name().unwrap();
                let told = told(&watches, reign).unwrap();
                let told: Vec<u64> = told.into_iter().map(|(number, _)| number).collect();
                for (key, (was, is)) in (0..).zip(before.iter().zip(values(&ledger))) {
                    prop_assert!(*was == is || told.contains(&key), "{}", key);
                    prop_assert!(*was == is || told.contains(&256), "{}", key);
                }
                watches.lose();
            }
        }
    }
}
