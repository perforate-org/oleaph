//! How long a member holds the parcels that blocks name.

use super::*;

#[test]
fn a_parcel_is_let_go_with_the_last_block_that_names_it() {
    let load = parcel(9, 1);
    let mut network = Network::of(CALM, &[], shedding);
    network.act(0, Event::Consigned(load.clone()));
    network.run(5);
    for seat in &network.seats {
        assert_eq!(seat.core.parcel(load.named()), Some(&load), "held");
    }
    heights(&mut network, 1..=6);
    for seat in &network.seats {
        assert_eq!(seat.core.parcel(load.named()), None, "let go");
    }
}

#[test]
fn a_parcel_is_held_while_a_block_that_waits_names_it() {
    // A block of member 4 of a later round, which names the parcel too.
    let load = parcel(9, 1);
    let mut other = Network::of(CALM, &[], shedding);
    other.run(18);
    other.act(3, Event::Consigned(load.clone()));
    other.run(22);
    let mut theirs = other.seats[3].kept.iter();
    let stray = theirs.find(|block| block.header().payload() == load.payload());
    let stray = stray.unwrap().clone();
    let mut network = Network::of(CALM, &[4], shedding);
    network.act(0, Event::Consigned(load.clone()));
    network.run(5);
    let named = network.seats[0]
        .core
        .blocks
        .iter()
        .find(|(_, block)| block.header().payload() == load.payload())
        .map(|(id, _)| *id)
        .unwrap();
    network.act(0, Event::Received(Box::new(stray.clone())));
    let mut alone = 0_usize;
    for part in 1..=10 {
        heights(&mut network, part..=part);
        let core = &network.seats[0].core;
        let waits = core.waiting.contains(stray.header().id());
        let held = core.parcel(load.named()).is_some();
        let first = core.block(named).is_some();
        assert_eq!(held, first || waits, "after height {part}");
        alone += usize::from(waits && !first);
    }
    assert!(alone > 0, "only the block that waits named it for a while");
    let core = &network.seats[0].core;
    assert_eq!(core.parcel(load.named()), None, "let go with that one");
}
