//! What a member keeps of what changed when it takes the others' state.

use oleaph_consensus::History;
use oleaph_feed::Act;
use oleaph_storage::{Deadline, Install, Recording};

use super::*;
use crate::fixture::{ingress, order};
use crate::replica::fixture::controlled;

/// As [`keeping`], and its clients may have changes kept.
fn recording() -> Ledger {
    controlled(keeping())
}

/// What the member at `seat` knows of what changed after `after`.
fn known(table: &Table, seat: usize, after: Deadline) -> History {
    let forever = Deadline::MAX;
    let holding = table.members[seat].holding();
    holding.changed((after, forever), forever).unwrap()
}

/// The keys that were written, as `history` tells.
fn keys(history: &History) -> Vec<Vec<u8>> {
    let History::Changed { changes, .. } = history else {
        panic!("it knows: {history:?}");
    };
    let acts = changes.entries.iter().flat_map(|entry| &entry.acts);
    let key = |act: &Act| {
        let Act::Put { key, .. } = act else {
            panic!("only keys are written: {act:?}");
        };
        key.clone()
    };
    acts.map(key).collect()
}

#[test]
fn a_member_that_takes_the_others_state_tells_only_what_changes_since() {
    let mut table = Table::shaped(recording, shedding);
    let kept = Write::Install(Install::Recording(Recording::Changes));
    let kept = kept.encode().unwrap().payload().to_vec();
    table.submit(0, order(&ingress(1_000_000, 1, kept)));
    table.carry();
    let whole = known(&table, 3, Deadline::ZERO);
    let History::Forgotten(began) = whole else {
        panic!("nothing was kept before: {whole:?}");
    };
    // The one that is cut off lacks what the others do, and let go of.
    table.cut = vec![4];
    for nonce in 2..=10 {
        table.submit(0, put(nonce, &format!("{nonce:02}"), b"1"));
        table.carry();
        table.expire(&[0, 1, 2]);
    }
    table.cut.clear();
    for _ in 0..6 {
        table.say();
    }
    assert!(table.leapt[3].is_some(), "it took their state");
    assert_eq!(keys(&known(&table, 0, began)).len(), 9);
    let lacked = known(&table, 3, began);
    let History::Forgotten(since) = lacked else {
        panic!("it says that it lacks some: {lacked:?}");
    };
    assert!(since > began);
    table.submit(3, put(11, "11", b"1"));
    table.carry();
    table.expire(&[0, 1, 2, 3]);
    assert_eq!(known(&table, 3, since), known(&table, 0, since));
    assert!(keys(&known(&table, 3, since)).contains(&b"11".to_vec()));
}
