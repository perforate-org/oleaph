//! Merges of a machine's pages, beside what it applies and its images.

use std::io;

use oleaph_cft::{Kept, Strain, Upkeep};

use super::super::Merge;
use super::*;

/// A machine in pages that applies some MiB and takes an image, over and over,
/// until a merge of its keys is due.
fn piled(replica: &Replica) -> (ShardMachine, Box<dyn Upkeep>) {
    let mut machine = filled(replica, 1);
    for key in 0..30 {
        large(&mut machine, 100..103);
        imaged(&mut machine, key);
        if let Some(upkeep) = machine.upkeep() {
            return (machine, upkeep);
        }
    }
    panic!("no merge was ever due");
}

fn imaged(machine: &mut ShardMachine, key: u8) {
    let at = machine.applied().next().unwrap();
    assert!(machine.apply(at, &put(&[b'm', key])).is_ok());
    assert!(machine.image(at).is_ok());
}

/// Does all of `upkeep`.
fn kept(upkeep: Box<dyn Upkeep>) -> Kept {
    upkeep.run(&|| Ok(())).unwrap()
}

/// What a machine that opens anew where `replica` was holds.
fn again(replica: &Replica, machine: ShardMachine) -> ShardState {
    drop(machine);
    keys(&replica.open())
}

#[test]
fn a_merge_goes_on_while_images_are_taken() {
    let replica = Replica::new(Keys::InPages);
    let (mut machine, upkeep) = piled(&replica);
    let others: Vec<_> = std::iter::from_fn(|| machine.upkeep()).take(9).collect();
    assert!(
        others.len() < 2,
        "one merge of its keys at a time, and of its graph"
    );
    drop(others);
    // Each time it asks whether to go on, another image is taken.
    let taking = parking_lot::Mutex::new((machine.clone(), 200..u8::MAX));
    let came = upkeep.run(&|| {
        let mut taking = taking.lock();
        let (beside, keys) = &mut *taking;
        keys.next().into_iter().for_each(|key| imaged(beside, key));
        drop(taking);
        Ok(())
    });
    assert_eq!(came.unwrap(), Kept::Done);
    assert!(taking.into_inner().1.start > 200, "it asked");
    imaged(&mut machine, 199);
    let held = keys(&machine);
    assert_eq!(machine.strain(), Strain::NONE);
    assert_eq!(again(&replica, machine), held);
}

#[test]
fn a_merge_of_pages_another_state_took_the_place_of_is_moot() {
    let replica = Replica::new(Keys::InPages);
    let (mut machine, upkeep) = piled(&replica);
    let leader = Replica::new(Keys::InPages);
    let mut ahead = filled(&leader, 200);
    send(&mut ahead, &mut machine);
    assert_eq!(kept(upkeep), Kept::Moot);
    assert_eq!(keys(&machine), keys(&ahead));
    let held = keys(&machine);
    assert_eq!(again(&replica, machine), held);
}

#[test]
fn a_merge_ends_once_its_replica_stopped() {
    let replica = Replica::new(Keys::InPages);
    let (mut machine, upkeep) = piled(&replica);
    let stopped = || Err(io::Error::other("it stopped"));
    assert!(upkeep.run(&stopped).is_err());
    let next = machine.upkeep().expect("it is due again");
    assert_eq!(kept(next), Kept::Done);
}

#[test]
fn a_merge_that_cannot_be_put_in_place_is_an_error() {
    let replica = Replica::new(Keys::InPages);
    let (machine, upkeep) = piled(&replica);
    drop(upkeep);
    let merging = machine.0.write().state.merging().unwrap();
    let full = |_| Err(io::Error::from(io::ErrorKind::StorageFull).into());
    let failed = Box::new(Merge::new(merging, full)).run(&|| Ok(()));
    assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::StorageFull);
}

#[test]
fn a_machine_in_memory_has_nothing_to_keep_up() {
    let replica = Replica::new(Keys::InMemory);
    let mut machine = filled(&replica, 1);
    (0..9).for_each(|key| imaged(&mut machine, key));
    assert!(machine.upkeep().is_none());
    assert_eq!(machine.strain(), Strain::NONE);
}

#[test]
fn a_machine_is_strained_while_its_merges_are_behind() {
    let replica = Replica::new(Keys::InPages);
    let mut machine = filled(&replica, 1);
    (0..40).for_each(|key| imaged(&mut machine, key));
    assert!(
        machine.strain() > Strain::new(400),
        "{:?}",
        machine.strain()
    );
}
