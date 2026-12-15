//! A member that writes down what it takes in and makes, and starts
//! again with it.

use oleaph_consensus::NodeId;
use oleaph_wal::Options;

use super::{Journal, Kept};
use crate::dag::{Batch, Block, Config, Core, Event, Parcel, Round, Step};
use crate::fixture::{key, vouchers};
use crate::view::Epoch;

fn config(node: u64) -> Config {
    Config::new(NodeId::new(node), key(node), vouchers(), Epoch::FIRST).restless()
}

/// Opens the journal in `dir`.
fn open(dir: &tempfile::TempDir) -> (Journal, Kept) {
    Journal::open(dir.path(), Options::default()).unwrap()
}

/// Members 2 to 4 with their blocks of round 1.
fn others() -> (Vec<Core>, Vec<Block>) {
    let mut cores: Vec<Core> = (2..=4).map(|node| Core::new(config(node))).collect();
    let first = cores
        .iter_mut()
        .flat_map(|core| core.handle(Event::Start).made().to_vec())
        .collect();
    (cores, first)
}

/// Tells `core` that `block` came, and writes down what it does.
fn receive(journal: &mut Journal, core: &mut Core, block: &Block) -> Step {
    let step = core.handle(Event::Received(Box::new(block.clone())));
    journal.keep(core, &step).unwrap();
    step
}

#[test]
fn a_member_starts_again_with_the_blocks_it_wrote_down() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, kept) = open(&dir);
    assert_eq!(kept, Kept::default());
    let mut core = kept.recover(config(1));
    let (_cores, first) = others();
    let started = core.handle(Event::Start);
    journal.keep(&core, &started).unwrap();
    let own = started.made()[0].clone();
    // It takes two blocks in and makes its block of round 2.
    let one = receive(&mut journal, &mut core, &first[0]);
    assert_eq!(one.taken(), [first[0].header().id()]);
    assert_eq!(one.made(), []);
    let two = receive(&mut journal, &mut core, &first[1]);
    assert_eq!(two.taken(), [first[1].header().id()]);
    let second = two.made()[0].clone();
    assert_eq!(core.round(), Round::new(2));
    drop(journal);
    // What it kept is all four, in the order it took them in, and it
    // makes no other block of the rounds it made one of.
    let (_journal, again) = open(&dir);
    assert_eq!(
        again.blocks(),
        [own, first[0].clone(), first[1].clone(), second.clone()]
    );
    let mut back = again.recover(config(1));
    assert_eq!(back.round(), Round::new(2));
    assert_eq!(back.block(second.header().id()), Some(&second));
    assert_eq!(back.handle(Event::Start).made(), []);
}

#[test]
fn a_member_starts_again_with_the_parcels_its_blocks_name() {
    let dir = tempfile::tempdir().unwrap();
    let (mut journal, kept) = open(&dir);
    let mut core = kept.recover(config(1));
    let (_cores, first) = others();
    let started = core.handle(Event::Start);
    journal.keep(&core, &started).unwrap();
    let load = Parcel::new(vec![7; Batch::LIMIT + 1]).unwrap();
    let given = core.handle(Event::Consigned(load.clone()));
    journal.keep(&core, &given).unwrap();
    let _one = receive(&mut journal, &mut core, &first[0]);
    let named = receive(&mut journal, &mut core, &first[1]).made()[0].clone();
    assert_eq!(named.header().payload(), load.payload());
    drop(journal);
    let (_journal, again) = open(&dir);
    let back = again.recover(config(1));
    assert_eq!(back.round(), Round::new(2));
    assert_eq!(back.parcel(load.named()), Some(&load));
    // Another member writes down the parcel with the block it took in.
    let other = tempfile::tempdir().unwrap();
    let (mut theirs, _none) = open(&other);
    let member = &mut Core::new(config(2));
    let begun = member.handle(Event::Start);
    theirs.keep(member, &begun).unwrap();
    let own = started.made()[0].clone();
    let _first = receive(&mut theirs, member, &own);
    let made = receive(&mut theirs, member, &first[1]);
    assert_eq!(made.made().len(), 1, "its block of round 2");
    let came = member.handle(Event::Delivered(NodeId::new(1), load.clone()));
    theirs.keep(member, &came).unwrap();
    let took = receive(&mut theirs, member, &named);
    assert_eq!(took.taken(), [named.header().id()]);
    // No block of its own follows: the next that does syncs both.
    drop(theirs);
    let (_theirs, found) = open(&other);
    assert!(found.blocks().contains(&named));
    let theirs_again = found.recover(config(2));
    assert_eq!(theirs_again.parcel(load.named()), Some(&load));
    assert_eq!(theirs_again.block(named.header().id()), Some(&named));
}

#[test]
fn a_record_that_is_none_is_not_read() {
    let mut kept = Kept::default();
    let frame = |body: &[u8]| super::FORMAT.write(Vec::new(), |out| out.write_all(body));
    assert!(kept.note(&frame(&[9]).unwrap()).is_err(), "no such record");
    assert!(
        kept.note(&frame(&[2, 1, 2, 3]).unwrap()).is_err(),
        "no parcel"
    );
    assert!(kept.note(&frame(&[1, 0]).unwrap()).is_err(), "no block");
    assert!(kept.note(&[1, 2, 3]).is_err(), "no frame");
    assert_eq!(kept, Kept::default());
}
