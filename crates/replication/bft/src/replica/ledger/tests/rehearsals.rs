//! A ledger that goes on to what copies of it came to, beside one that runs
//! each height itself: no one can tell them apart.

use oleaph_shard::ShardState;
use proptest::prelude::*;

use super::put;
use super::threads::{Ask, ask, block, ledger};
use crate::Annals;
use crate::Docket;
use crate::fixture::{Tick, vouchers};
use crate::replica::ledger::{Rehearsed, Rehearsing, Tries};
use crate::replica::{Ledger, Settled};
use crate::view::Time;

/// What becomes of the commands of each of `ticks`, run on copies one after
/// another from `ledger` on, each beside the calls of the one after it.
pub(in crate::replica::ledger) fn rehearsed(ledger: &Ledger, ticks: &[Tick]) -> Vec<Rehearsed> {
    let heights = ticks.iter().map(|tick| {
        let dockets = tick.commands().map(Docket::from);
        (tick.time(), dockets.collect::<Vec<_>>())
    });
    let heights: Vec<_> = heights.collect();
    let coming = |place: usize| {
        let (time, dockets) = heights.get(place)?;
        Some((*time, dockets.iter().collect()))
    };
    let mut copy = Rehearsing::of(ledger).unwrap();
    let mut foreseen = Tries::default();
    let (mut all, vouchers) = (Vec::new(), vouchers());
    for (next, height) in (1..).zip(0..heights.len()) {
        let beside = (foreseen, coming(next));
        let (ran, tries) = copy
            .run(coming(height).unwrap(), &vouchers, beside)
            .unwrap();
        foreseen = tries;
        copy = ran.next().unwrap();
        all.push(ran);
    }
    all
}

/// A height that writes `value`.
fn writes(value: &str) -> Tick {
    Tick::untimed(vec![put("a", value)])
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    #[test]
    fn a_ledger_comes_to_what_its_copies_did(
        kept in prop_oneof![1..100_u64, Just(4096)],
        blocks in proptest::collection::vec(
            (0..40_000_000_000_u64, proptest::collection::vec(ask(), 0..40)),
            1..12,
        ),
        far in 1..5_usize,
        named in proptest::collection::vec(any::<bool>(), 12),
    ) {
        let (mut own, mut other) = (ledger(kept), ledger(kept));
        let (mut now, mut nonce) = (0_u64, 0);
        let ticks: Vec<Tick> = blocks.iter().map(|(later, asks)| {
            now = now.checked_add(*later).unwrap();
            let asks: &[Ask] = asks;
            block(asks, (now, &mut nonce))
        }).collect();
        let mut named = named.into_iter();
        for some in ticks.chunks(far) {
            for (tick, ran) in some.iter().zip(rehearsed(&other, some)) {
                let settled: Vec<Settled> = own.apply(tick, &vouchers());
                prop_assert_eq!(ran.adopted_by(&mut other).unwrap(), Some(settled));
                // A height left without a name is named with a later one.
                if named.next() == Some(true) {
                    other.name().unwrap();
                    prop_assert_eq!(other.attested(), own.attested());
                }
            }
            other.name().unwrap();
            prop_assert_eq!(&other, &own);
            prop_assert_eq!(other.attested(), other.afresh());
            let annals = Annals::default();
            let [own, same] = [&mut own, &mut other]
                .map(|ledger| ledger.checkpoint_from(&annals, &[]).unwrap().milestone());
            prop_assert_eq!(own, same);
        }
    }
}

#[test]
fn a_copy_leaves_the_ledger_as_it_was() {
    let mut ledger = Ledger::new(ShardState::default());
    let _first = ledger.apply(&writes("1"), &vouchers());
    let before = (ledger.clone(), ledger.attested());
    let _ran = rehearsed(&ledger, &[writes("2"), writes("3")]);
    assert_eq!((ledger.clone(), ledger.attested()), before);
}

#[test]
fn a_ledger_takes_only_what_its_next_height_came_to() {
    let mut ledger = Ledger::new(ShardState::default());
    let ticks = [writes("1"), writes("2")];
    let mut ran = rehearsed(&ledger, &ticks).into_iter();
    let (first, second) = (ran.next().unwrap(), ran.next().unwrap());
    let before = ledger.clone();
    assert_eq!(
        second.adopted_by(&mut ledger).unwrap(),
        None,
        "the one after it"
    );
    assert_eq!(ledger, before);
    assert!(first.clone().adopted_by(&mut ledger).unwrap().is_some());
    assert_eq!(
        first.adopted_by(&mut ledger).unwrap(),
        None,
        "it took it already"
    );
}

#[test]
fn a_ledger_kept_since_takes_nothing_of_copies_from_before() {
    let mut ledger = Ledger::new(ShardState::default());
    let _first = ledger.apply(&writes("1"), &vouchers());
    let ran = rehearsed(&ledger, &[writes("2")]).remove(0);
    let _kept = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
    let before = ledger.clone();
    assert_eq!(ran.adopted_by(&mut ledger).unwrap(), None);
    assert_eq!(ledger, before);
    // One copied since, it does.
    let since = rehearsed(&ledger, &[writes("2")]).remove(0);
    assert!(since.adopted_by(&mut ledger).unwrap().is_some());
}

#[test]
fn a_ledger_that_watches_for_a_moment_has_no_copy() {
    let ledger = Ledger::new(ShardState::default());
    let ran = rehearsed(&ledger, &[writes("1")]).remove(0);
    let mut watching = ledger.watching(Time::new(u64::MAX));
    assert!(Rehearsing::of(&watching).is_none());
    assert_eq!(ran.adopted_by(&mut watching).unwrap(), None);
}
