//! What a member tells of its heights gives its ledger again.

use std::collections::BTreeMap;
use std::io;
use std::num::NonZeroU64;
use std::time::Duration;

use oleaph_codec::Reader;
use oleaph_shard::ShardState;
use oleaph_storage::{
    Command, Deadline, Decide, Decision, Draft, KvState, Moments, Prepare, Primary, Retention,
    SpaceId, Span, TxnId, Version, Window, WriteBatch,
};

use super::{Table, Write, keeping, put, unwritten};
use crate::checkpoint::{ChunkHash, Height};
use crate::committee::{Domain, Vouchers};
use crate::dag::past::trail::Trail;
use crate::dag::{
    Certificate, Inventory, Lineage, Passed, Picture, Recollection, Replay, Rewind, Settling,
    Stretch, Trailed, Unfounded, Weight,
};
use crate::fixture::{change_to, ingress, order, vouchers};
use crate::order::{Docket, Order};
use crate::rejection::Rejection;
use crate::replica::{Bygone, Keys, Ledger, Settled, Tenant, moment};
use crate::view::{Epoch, Time};

/// What the member at `seat` told of its heights, as a record keeps it.
fn record(table: &Table, seat: usize) -> Vec<Passed> {
    let passed = table.settled[seat].iter().map(Settling::passed);
    let kept = passed.map(|passed| {
        let mut bytes = Vec::new();
        passed.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        let read = Passed::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        assert_eq!(read, passed, "it reads back");
        read
    });
    kept.collect()
}

/// A certificate of the ledger at `height`.
fn word(table: &Table, height: Height) -> &Certificate {
    let of = |word: &&Certificate| word.applied().height() == height;
    table.words.iter().find(of).unwrap()
}

/// Writes `count` keys, a height each.
fn write(table: &mut Table, count: u8) {
    for nonce in 1..=count {
        table.submit(0, put(nonce, &nonce.to_string(), b"1"));
        table.carry();
    }
}

fn replay(ledger: Ledger) -> Replay {
    Replay::new(ledger, Lineage::new(vouchers()))
}

/// Plays what the member at `seat` told of its heights, and says which of
/// them a certificate shows.
fn play(table: &Table, seat: usize) -> (Replay, Vec<Height>) {
    let mut replay = replay(keeping());
    let mut shown = Vec::new();
    for passed in &record(table, seat) {
        replay.pass(passed).unwrap();
        let of = |word: &&Certificate| word.applied().height() == passed.height();
        if let Some(word) = table.words.iter().find(of) {
            replay.show(word).unwrap();
            shown.push(passed.height());
        }
    }
    (replay, shown)
}

#[test]
fn a_record_gives_each_state_the_committee_signed() {
    let mut table = Table::of(keeping);
    write(&mut table, 7);
    let (replay, shown) = play(&table, 1);
    assert!(shown.len() >= 2, "{shown:?}");
    assert_eq!(replay.ledger().height(), Height::new(7));
    let own = table.members[0].holding().ledger().attested();
    assert_eq!(replay.ledger().attested(), own);
}

#[test]
fn a_record_plays_heights_that_had_a_random_value() {
    let mut table = Table::of(keeping);
    table.submit(0, Order::Ask.encode());
    table.carry();
    table.say();
    for nonce in 1..=2 {
        let asking = Docket::new(put(nonce, "a", &[nonce])).asking();
        table.submit(0, asking.as_bytes().to_vec());
        table.carry();
    }
    let drew = table.settled[0].iter().filter(|one| one.value.is_some());
    assert_eq!(drew.count(), 2);
    let (replay, shown) = play(&table, 0);
    assert!(shown.len() >= 2, "{shown:?}");
    assert_eq!(replay.ledger().height(), table.ledger(0).0);
}

/// The state the member at seat 0 settled on, and the heights after it.
fn halfway(table: &Table) -> (Picture, Vec<Passed>) {
    let picture = table.members[0].picture().unwrap();
    let mut record = record(table, 0);
    let state = picture.state();
    let mut kept = record.iter().filter_map(Passed::kept);
    assert!(kept.any(|kept| kept == state), "one the shard kept");
    record.retain(|passed| passed.height() > state.height());
    (picture, record)
}

/// Has `replay` move on to `picture`.
fn leap(replay: &mut Replay, picture: &Picture) -> io::Result<()> {
    let (inventory, parts) = copy(picture);
    let part = |name: &ChunkHash| Ok(parts[name].clone());
    replay.leap(picture.state().height(), &inventory, part)
}

/// What `picture` is made of, and each part of it.
fn copy(picture: &Picture) -> (Inventory, BTreeMap<ChunkHash, Vec<u8>>) {
    let mut parts = BTreeMap::new();
    let put = |name: &ChunkHash, part: &[u8]| {
        assert_eq!(parts.insert(*name, part.to_vec()), None, "each once");
        Ok(())
    };
    let inventory = picture.copy(|_| Ok(true), put).unwrap().unwrap();
    assert_eq!(parts.len(), inventory.parts().count(), "all of them");
    (inventory, parts)
}

#[test]
fn a_record_plays_on_from_a_state_the_shard_kept() {
    let mut table = Table::of(keeping);
    write(&mut table, 9);
    let (picture, later) = halfway(&table);
    let mut replay = replay(keeping());
    leap(&mut replay, &picture).unwrap();
    assert_eq!(picture.state().height(), Height::new(6));
    let loose = Err(Unfounded::Loose(6));
    let early = word(&table, Height::new(6));
    assert_eq!(replay.show(early), loose, "it names the one kept before");
    // The ledger after it names it, and shows it so.
    let (first, _) = later.split_first().unwrap();
    replay.pass(first).unwrap();
    replay.show(word(&table, Height::new(7))).unwrap();

    // A state that is not the one named is none to start from.
    let (inventory, parts) = copy(&picture);
    for spoiled in inventory.parts() {
        let whole = &parts[&spoiled];
        assert!(Inventory::is_named(&spoiled, whole), "a chunk, or keys");
        assert!(!Inventory::is_named(&ChunkHash::of(b"another"), whole));
        assert!(!Inventory::is_named(&spoiled, b"another"));
        let part = |name: &ChunkHash| {
            let mut part = parts[name].clone();
            if *name == spoiled {
                *part.last_mut().unwrap() ^= 1;
            }
            Ok(part)
        };
        let mut other = Replay::new(keeping(), Lineage::new(vouchers()));
        assert!(other.leap(Height::new(6), &inventory, part).is_err());
    }
}

#[test]
fn a_record_that_was_tampered_with_shows() {
    let mut table = Table::of(unwritten);
    write(&mut table, 3);
    let record = record(&table, 0);
    let [first, second, third] = record.as_slice() else {
        panic!("a height each");
    };
    let word = word(&table, Height::new(3));

    let mut skipping = replay(unwritten());
    skipping.pass(first).unwrap();
    let astray = Unfounded::Astray {
        height: 3,
        after: 1,
    };
    assert_eq!(skipping.pass(third), Err(astray), "a height left out");
    let elsewhere = Unfounded::Elsewhere {
        certified: 3,
        height: 1,
    };
    assert_eq!(skipping.show(word), Err(elsewhere), "of another height");

    // The second height without its command, and at another time.
    let place = (second.height(), second.time(), second.epoch());
    let commands = vec![put(2, "2", b"1").into()];
    let later = third.time().after(Duration::from_secs(1));
    let late = (second.height(), later, second.epoch());
    for changed in [
        Passed::new(place, Vec::new(), None),
        Passed::new(late, commands, None),
    ] {
        let mut replay = replay(unwritten());
        for passed in [first, &changed, third] {
            replay.pass(passed).unwrap();
        }
        assert_eq!(replay.show(word), Err(Unfounded::Other(3)));
    }

    let unknown = Passed::new(
        (first.height(), first.time(), Epoch::new(4)),
        Vec::new(),
        None,
    );
    let mut replay = replay(unwritten());
    assert_eq!(
        replay.pass(&unknown),
        Err(Unfounded::Unknown(Epoch::new(4)))
    );
    // A certificate no committee of the shard signed.
    for passed in &record {
        replay.pass(passed).unwrap();
    }
    let forged = Certificate::of(word.applied(), []);
    let short = Rejection::Short { have: 0, need: 3 };
    assert_eq!(replay.show(&forged), Err(Unfounded::Forged(short)));
}

#[test]
fn a_record_gives_the_shard_back_as_it_was_as_a_second_began() {
    const SECOND: u64 = 1_000_000_000;
    let mut table = Table::of(keeping);
    // A second begins with the heights 4 and 8, and two with the 7th.
    for nonce in 1..=9 {
        let later = match nonce {
            4 | 8 => SECOND,
            7 => 2 * SECOND,
            _ => 0,
        };
        table.clock = table.clock.strict_add(later);
        let write = Write::Kv(WriteBatch::new().put(nonce.to_string(), b"1"));
        let write = write.encode().unwrap().payload().to_vec();
        table.submit(0, order(&ingress(10 * SECOND, nonce, write)));
        table.carry();
    }
    let (_, later) = halfway(&table);
    let passed = record(&table, 0);
    let seconds: Vec<_> = passed.iter().map(|one| one.time().second()).collect();
    assert_eq!(seconds, [0, 0, 0, 1, 1, 1, 3, 4, 4]);
    // A certificate of any height after does.
    let words = table.words.iter();
    let heights: Vec<_> = words.map(|word| word.applied().height().get()).collect();
    assert!(heights.len() > 3, "{heights:?}");
    let of = |certified: &[u64]| {
        let of = table.words.iter().cloned();
        let of = of.filter(|word| certified.contains(&word.applied().height().get()));
        Stretch::new(passed.clone(), of.collect())
    };
    let [none, last, all] = [&[], &[9][..], &heights].map(of);
    let climb = |to, stretches: &[&Stretch]| {
        let stretches = stretches.iter().map(|stretch| Ok((*stretch).clone()));
        Recollection::play(replay(keeping()), Time::new(to), stretches)
    };
    let key = |nonce: u8| nonce.to_string().into_bytes();
    let window = |nonce| Window::from(Span::only(&key(nonce)));
    for (to, held) in [
        (SECOND, 3),
        (2 * SECOND - 1, 3),
        (2 * SECOND, 6),
        (3 * SECOND, 6),
        (4 * SECOND, 7),
    ] {
        // The second of two may hold heights that the first did.
        for stretches in [vec![&all, &all], vec![&last], vec![&none, &last]] {
            let there = climb(to, &stretches).unwrap();
            assert_eq!(there.value(&key(held)).unwrap().as_deref(), Some(&b"1"[..]));
            let unwritten = there.value(&key(held + 1)).unwrap();
            assert_eq!(unwritten, None, "written later: {to}");
            let signed = table.words.iter().map(Certificate::applied);
            let mut signed = signed.filter(|one| one.height().get() == u64::from(held));
            assert!(signed.all(|one| one.root() == there.root()), "{to}");

            let shard = keeping().shard().id();
            let at = Deadline::from_nanos(to);
            let (testimony, grounds) = there.begin(Tenant::new(4)).unwrap();
            let grounds = grounds.unwrap();
            let [since, _] = grounds.proofs() else {
                panic!("a state certified since, and what it held");
            };
            let opened = since.open(&vouchers(), Weight::Quorum).unwrap();
            let summary = opened.state().unwrap();
            let leads = |second| {
                let bygone = Bygone::new(shard, second, [vouchers().name()].into());
                testimony.leads(summary, &bygone)
            };
            assert_eq!(leads(at), Some(there.root()));
            let after = usize::from(held);
            let [own, next] = [seconds[after - 1], seconds[after]];
            for other in [own, next + 1] {
                let led = leads(Deadline::from_nanos(other * SECOND));
                assert_eq!(led, None, "not as {other} began");
            }

            let parts = there.show(&window(held)).unwrap().unwrap();
            let [proof] = parts.proofs() else {
                panic!("one proof");
            };
            let shown = proof.within(there.root());
            let shown = shown.keys(shown.state().unwrap().version(), &window(held));
            let entry = (key(held), b"1".to_vec());
            assert_eq!(shown, Ok(Keys::Read(vec![entry])));
        }
    }

    // None says yet what the shard was as a later second began.
    let now = passed[8].time().get();
    let early = climb(5 * SECOND, &[&all]);
    assert_eq!(early.unwrap_err(), Unfounded::Short(now));
    let unsigned = climb(SECOND, &[&none]);
    assert_eq!(unsigned.unwrap_err(), Unfounded::Short(now));
    // The heights before those it is at are passed over, and none left out.
    let rest = Stretch::new(later, Vec::new());
    let gap = climb(SECOND, &[&rest]);
    assert!(matches!(gap, Err(Unfounded::Astray { .. })));
}

/// A ledger whose state keeps what one version before the newest wrote.
fn forgetful() -> Ledger {
    let retention = Retention::new(NonZeroU64::MIN);
    let shard = ShardState::default().shard().clone();
    Ledger::new(ShardState::new(shard, KvState::new(retention)))
}

#[test]
fn a_certificate_long_after_the_last_shows_nothing_of_the_heights_between() {
    let mut table = Table::of(forgetful);
    write(&mut table, 4);
    let mut replay = replay(forgetful());
    let record = record(&table, 0);
    for passed in &record {
        replay.pass(passed).unwrap();
    }
    let last = word(&table, Height::new(4));
    assert_eq!(replay.show(last), Err(Unfounded::Loose(4)));
}

#[test]
fn a_record_goes_on_through_the_committees_the_shard_had() {
    let mut table = Table::new();
    write(&mut table, 1);
    table.submit(1, Order::Change(change_to(1, &[1, 2, 3])).encode());
    table.carry();
    table.submit(0, put(9, "later", b"1"));
    table.carry();
    let record = record(&table, 0);
    let last = record.last().unwrap();
    assert_eq!(last.epoch(), Epoch::new(1), "the next committee decided it");

    let mut lineage = Lineage::new(vouchers());
    assert!(lineage.has(&vouchers()), "the first epoch's");
    for succession in table.members[0].successions(Epoch::FIRST, 9).unwrap() {
        lineage.learn(&succession).unwrap();
        lineage.learn(&succession).unwrap();
    }
    let elsewhere = Domain::new([9; 32]);
    let others = Vouchers::new(Epoch::FIRST, vouchers().committee().clone(), elsewhere);
    assert!(!lineage.has(&others), "of another domain");
    let mut replay = Replay::new(unwritten(), lineage);
    for passed in &record {
        replay.pass(passed).unwrap();
    }
    replay.show(word(&table, last.height())).unwrap();
}

/// What the trail of the member at seat 0 holds past `after`, and past the
/// certificate of `shown`.
fn past(table: &mut Table, after: u64, shown: u64, bytes: u64) -> Stretch {
    let trailed = table.members[0].trailed(Height::new(after), Height::new(shown), bytes);
    match trailed.unwrap() {
        Trailed::Heights(stretch) => stretch,
        Trailed::Gone(height) => panic!("gone up to {height:?}"),
    }
}

/// The heights of the heights and of the certificates in `stretch`.
fn heights(stretch: &Stretch) -> (Vec<u64>, Vec<u64>) {
    let passed = stretch.passed().iter().map(|one| one.height().get());
    let words = stretch.words().iter();
    let words = words.map(|word| word.applied().height().get());
    (passed.collect(), words.collect())
}

#[test]
fn a_trail_holds_the_heights_until_they_are_recorded() {
    let mut table = Table::of(unwritten);
    write(&mut table, 4);
    let all = past(&mut table, 0, 0, u64::MAX);
    assert_eq!(heights(&all), (vec![1, 2, 3, 4], vec![1, 4]), "few words");
    assert!(!all.is_empty());
    assert_eq!(all.passed(), record(&table, 0));
    let held: u64 = all.passed().iter().map(Passed::len).sum();
    assert_eq!(table.members[0].unrecorded(), held);
    let mut bytes = Vec::new();
    all.encode(&mut bytes).unwrap();
    let mut reader = Reader::new(&bytes);
    assert_eq!(Stretch::decode(&mut reader).as_ref(), Ok(&all));
    reader.finish().unwrap();
    let one = past(&mut table, 1, 1, 1);
    assert_eq!(heights(&one), (vec![2], vec![]), "one at least");
    assert_eq!(heights(&past(&mut table, 2, 1, 1)).0, [3], "the next");
    let gone = table.members[0].trailed(Height::new(1), Height::ZERO, 1);
    assert_eq!(gone, Some(Trailed::Gone(Height::new(2))));
    assert_eq!(
        heights(&past(&mut table, 2, 1, u64::MAX)),
        (vec![3, 4], vec![4])
    );
    let word = past(&mut table, 4, 1, 1);
    assert_eq!(heights(&word), (vec![], vec![4]), "a word alone");
    assert!(!word.is_empty());
    assert!(
        past(&mut table, 4, 4, u64::MAX).is_empty(),
        "nothing said twice"
    );
}

#[test]
fn a_record_that_lost_heights_goes_on_from_the_last_state() {
    let mut table = Table::of(keeping);
    // More than the trail holds.
    write(&mut table, 40);
    let member = &mut table.members[0];
    let Some(Trailed::Gone(before)) = member.trailed(Height::ZERO, Height::ZERO, 1) else {
        panic!("it holds them all");
    };
    let state = member.picture().unwrap().state().height();
    assert!(before <= state, "{before:?} is gone, {state:?} is kept");
    let last = member.height();
    let after = past(&mut table, state.get(), 0, u64::MAX);
    let all = state.get() + 1..=last.get();
    assert_eq!(heights(&after).0, all.collect::<Vec<_>>());
}

/// The heights and certificates `trail` holds past `after`.
fn held(trail: &mut Trail, after: u64) -> (Vec<u64>, Vec<u64>) {
    match trail.past(Height::new(after), Height::ZERO, u64::MAX) {
        Trailed::Heights(stretch) => heights(&stretch),
        Trailed::Gone(height) => panic!("gone up to {height:?}"),
    }
}

#[test]
fn a_trail_holds_as_many_bytes_as_it_may() {
    let mut table = Table::of(unwritten);
    write(&mut table, 3);
    let record = record(&table, 0);
    let two = record[..2].iter().map(Passed::len).sum();
    let mut trail = Trail::new(two, Height::ZERO, Time::ZERO);
    trail.pass(record[0].clone());
    trail.pass(record[1].clone());
    assert_eq!(held(&mut trail, 0).0, [1, 2]);
    assert_eq!(trail.bytes(), two);
    let one = trail.past(Height::ZERO, Height::ZERO, record[0].len());
    let one = Trailed::Heights(Stretch::new(record[..1].to_vec(), Vec::new())) == one;
    assert!(one, "as many bytes as asked for");
    trail.pass(record[2].clone());
    assert_eq!(held(&mut trail, 0).0, [1, 2, 3], "no state is after them");
    trail.settle(Height::new(3));
    let gone = trail.past(Height::ZERO, Height::ZERO, u64::MAX);
    assert_eq!(gone, Trailed::Gone(Height::new(1)));
    assert_eq!(held(&mut trail, 1).0, [2, 3], "it may hold two");

    let (height, time) = (Height::new(9), Time::new(90));
    trail.leap(height, time);
    assert_eq!(trail.kept(height), Some(time));
    let before = trail.past(Height::new(3), Height::ZERO, u64::MAX);
    assert_eq!(before, Trailed::Gone(height), "it holds none before");
}

#[test]
fn a_trail_holds_what_comes_after_the_last_state() {
    let mut table = Table::of(unwritten);
    write(&mut table, 4);
    let record = record(&table, 0);
    let mut trail = Trail::new(0, Height::ZERO, Time::ZERO);
    for passed in &record[..3] {
        trail.pass(passed.clone());
    }
    trail.settle(Height::new(2));
    trail.settle(Height::new(1));
    trail.pass(record[3].clone());
    let gone = trail.past(Height::new(1), Height::ZERO, u64::MAX);
    assert_eq!(gone, Trailed::Gone(Height::new(2)));
    assert_eq!(held(&mut trail, 2).0, [3, 4], "however many bytes");
}

#[test]
fn a_trail_remembers_four_states_and_those_after_the_last_it_settled_on() {
    let mut table = Table::of(keeping);
    write(&mut table, 8);
    let mut trail = Trail::new(u64::MAX, Height::ZERO, Time::ZERO);
    for passed in record(&table, 0) {
        let (height, kept) = (passed.height().get(), passed.kept().is_some());
        let time = kept.then(|| passed.time());
        trail.pass(passed);
        assert_eq!(trail.kept(Height::new(height)), time);
        let first = trail.kept(Height::ZERO);
        assert!(first.is_some(), "at {height}");
    }
    trail.settle(Height::ZERO);
    assert!(trail.kept(Height::ZERO).is_some(), "it goes on from there");
    trail.settle(Height::new(8));
    assert!(trail.kept(Height::ZERO).is_none(), "one of five");
    assert!(trail.kept(Height::new(2)).is_some(), "the oldest of four");
}

#[test]
fn a_trail_holds_a_certificate_until_its_height_is_applied() {
    let mut table = Table::of(unwritten);
    write(&mut table, 3);
    let record = record(&table, 0);
    let mut trail = Trail::new(u64::MAX, Height::ZERO, Time::ZERO);
    let at = |height: u64| (Height::new(height), Version::new(height));
    for passed in &record[..2] {
        trail.pass(passed.clone());
    }
    let (height, version) = at(2);
    for _ in 0..2 {
        trail.word(word(&table, Height::new(1)), height, version);
    }
    trail.word(word(&table, Height::new(3)), height, version);
    trail.reach(height, version);
    assert_eq!(held(&mut trail, 0), (vec![1, 2], vec![1]), "once");
    trail.pass(record[2].clone());
    let (last, latest) = at(3);
    trail.reach(last, latest);
    assert_eq!(held(&mut trail, 0), (vec![1, 2, 3], vec![1, 3]));

    // Those recorded go, but for the last, which tells which are later.
    let _later = trail.past(Height::ZERO, Height::new(1), u64::MAX);
    assert_eq!(held(&mut trail, 0).1, [3]);
    let _none = trail.past(Height::ZERO, Height::new(3), u64::MAX);
    assert_eq!(held(&mut trail, 0).1, [3]);
}

#[test]
fn a_member_shows_the_state_its_trail_goes_on_from() {
    let mut table = Table::of(keeping);
    assert!(table.members[0].picture().is_none(), "none kept yet");
    write(&mut table, 7);
    let all = past(&mut table, 0, 0, u64::MAX);
    assert_eq!(heights(&all).1, [1, 2, 3, 4, 5, 6, 7], "one for each state");
    let member = &table.members[0];
    let picture = member.picture().unwrap();
    // The one at six is written, but the member does not know yet.
    assert_eq!(picture.state().height(), Height::new(4));
    let (inventory, _) = copy(&picture);
    let none = |_: &ChunkHash, _: &[u8]| Err(io::Error::other("nothing lacks"));
    let again = picture.copy(|_| Ok(false), none).unwrap();
    assert_eq!(again.as_ref(), Some(&inventory));
    let mut bytes = Vec::new();
    inventory.encode(&mut bytes).unwrap();
    let mut reader = Reader::new(&bytes);
    assert_eq!(Inventory::decode(&mut reader).as_ref(), Ok(&inventory));
    reader.finish().unwrap();
    let mut replay = replay(keeping());
    leap(&mut replay, &picture).unwrap();
    assert_eq!(replay.ledger().now(), picture.time());
    let mut rewind = Rewind::new(replay, picture.time());
    rewind.play(&past(&mut table, 0, 0, u64::MAX)).unwrap();
    assert_eq!(rewind.finish().unwrap().height(), Height::new(4));
}

#[test]
fn a_record_gives_the_ledger_as_it_was_at_a_moment() {
    let mut table = Table::of(unwritten);
    write(&mut table, 5);
    let stretch = past(&mut table, 0, 0, u64::MAX);
    let at = |height: usize| stretch.passed()[height - 1].time();
    let rewind = |to| Rewind::new(replay(unwritten()), to);

    let mut third = rewind(at(3));
    assert!(!third.is_there());
    third.play(&stretch).unwrap();
    assert!(third.is_there());
    third.play(&stretch).unwrap();
    let ledger = third.finish().unwrap();
    assert_eq!(ledger.height(), Height::new(3), "with its own height");
    assert!(ledger.kv().get(b"3").unwrap().is_some());
    assert!(ledger.kv().get(b"4").unwrap().is_none());

    // Nothing shows that the last height is the last at its moment.
    let mut last = rewind(at(5));
    last.play(&stretch).unwrap();
    let short = Unfounded::Short(at(5).get());
    assert_eq!(last.finish().map(|there| there.height()), Err(short));

    // A tick does, once the committee signed it.
    let mut idle = rewind(at(5));
    table.submit(0, Order::Tick.encode());
    table.carry();
    idle.play(&stretch).unwrap();
    let ticked = past(&mut table, 3, 5, u64::MAX);
    let unsigned = Stretch::new(ticked.passed().to_vec(), Vec::new());
    idle.play(&unsigned).unwrap();
    assert!(!idle.is_there(), "one may be left out before it");
    idle.play(&ticked).unwrap();
    assert_eq!(idle.finish().unwrap().height(), Height::new(5));
    assert_eq!(table.ran(0).last(), Some(&Settled::Ticked));
}

/// The orders of a transaction that writes `c`, and commits at `at`.
fn ahead(at: Deadline) -> Vec<Vec<u8>> {
    let primary = || Primary::new(SpaceId::DEFAULT, "c");
    let mut draft = Draft::new(Version::ZERO);
    draft.put("c", "1");
    let part = draft.into_part(SpaceId::DEFAULT);
    let (id, until) = (TxnId::new(1), Deadline::from_millis(60_000));
    let prepare = Prepare::alone(id, primary(), until, part).unwrap();
    let decide = Decide::new(id, primary(), until, Decision::Commit(Moments::since(at)));
    let commands = [Command::Prepare(prepare), Command::Decide(decide)];
    let orders = (7..).zip(commands).map(|(nonce, command)| {
        let bytes = command.encode().unwrap().payload().to_vec();
        order(&ingress(1_000_000_000, nonce, bytes))
    });
    orders.collect()
}

#[test]
fn a_moment_may_end_within_a_height() {
    let mut table = Table::of(unwritten);
    for ordered in ahead(Deadline::from_millis(5)) {
        table.submit(0, ordered);
    }
    table.submit(0, put(1, "d", b"1"));
    table.carry();
    let to = table.members[0].holding().ledger().now();
    write(&mut table, 2);
    let stretch = past(&mut table, 0, 0, u64::MAX);
    let at_five = Time::new(5_000_000);
    assert!(moment(to) < moment(at_five), "it commits ahead");
    let now = table.members[0].holding().ledger().kv().now();
    assert_eq!(now, moment(at_five), "and moved the clock");

    let mut rewind = Rewind::new(replay(unwritten()), to);
    rewind.play(&stretch).unwrap();
    let then = rewind.finish().unwrap();
    let held = |key: &str| then.kv().get(key.as_bytes()).unwrap().is_some();
    assert_eq!(
        ["c", "d", "1"].map(held),
        [false; 3],
        "nothing it was before"
    );
    assert_eq!(then.kv().pending().count(), 1, "but for what is prepared");

    let late = |ledger: Ledger, moment| Rewind::new(replay(ledger), moment).is_late();
    let after = table.members[0].holding().ledger().clone();
    assert!(late(after.clone(), to));
    assert!(!late(after, at_five));
    assert!(!late(then, to));
}
