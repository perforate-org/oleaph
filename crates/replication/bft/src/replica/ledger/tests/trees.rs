//! Which of its keys a ledger looks up to keep its state: a member stands still
//! meanwhile, so they are not to be more for more keys.

use std::cell::Cell;

use oleaph_shard::{Epoch, ShardId, ShardState, Split};
use oleaph_storage::{Command, KvState, Version, WriteBatch};

use crate::replica::ledger::parted::part;
use crate::replica::states::Depot;
use crate::replica::terms::Terms;
use crate::replica::{Annals, Ledger, Parted, Settled};

/// A ledger of enough keys that its tree is kept in several parts.
fn large() -> Ledger {
    let mut kv = KvState::default();
    let batch = (0..2_000).fold(WriteBatch::new(), |batch, key| {
        batch.put(format!("{key:04}"), [7; 600])
    });
    let _applied = kv.apply(Version::new(1), Command::Kv(batch)).unwrap();
    Ledger::new(ShardState::new(crate::fixture::shard(), kv))
}

/// How many subtrees of its keys `ledger` would look up to keep its state.
fn looked_up(ledger: &Ledger) -> usize {
    let asked = Cell::new(0_usize);
    let _twigs = ledger.tree.keys(|_, _| {
        asked.set(asked.get().saturating_add(1_usize));
        true
    });
    asked.get()
}

#[test]
fn a_ledger_looks_up_no_key_that_did_not_change_since_it_kept_its_state() {
    let dir = tempfile::tempdir().unwrap();
    let mut depot = Depot::open(dir.path().to_path_buf()).unwrap();
    let mut ledger = large().housed(&depot.keys()).unwrap();
    assert!(looked_up(&ledger) > 1, "it knows nothing yet");
    let state = ledger.checkpoint_from(&Annals::default(), &[]).unwrap();
    depot.keep(state).unwrap();
    ledger.shelved(&depot.written(0).unwrap().unwrap());
    assert_eq!(looked_up(&ledger), 0);
    // Neither does one that starts again,
    let mut again = Depot::open(dir.path().to_path_buf()).unwrap();
    let found = again.find(|_, _| true).unwrap().unwrap().newest();
    let resumed = Ledger::new(ShardState::default()).resume(found).unwrap();
    assert_eq!(looked_up(&resumed), 0);
    // nor either half of it, whose trees are parts of its own.
    let split = Split::new("1000", ShardId::new(8), Epoch::ZERO);
    let right = part(&mut ledger.state, &mut ledger.touched, &split);
    let right = Parted::new(right.ok().flatten().unwrap(), Terms::first());
    let mut settled = [Settled::Listed(1, vec![right.clone()])];
    ledger.hand_on(&mut settled).unwrap();
    assert_eq!(looked_up(&ledger), 0);
    let grown = settled[0].parted()[0].clone();
    let born = Ledger::born(grown).unwrap();
    assert_eq!(looked_up(&born), 0);
    let anew = Ledger::born(right).unwrap();
    assert!(looked_up(&anew) > 1);
    assert!(born.tree == anew.tree, "the same tree");
}
