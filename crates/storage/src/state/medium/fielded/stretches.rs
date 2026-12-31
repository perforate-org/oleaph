//! How the stretches a state tallies its keys by grow and part.

use oleaph_cow::Weigh as _;

use super::Fielded;
use crate::state::medium::Lanes as _;
use crate::state::{Version, Versions};

fn held(len: usize) -> Versions {
    Versions::once(Version::new(1), &vec![7; len])
}

#[test]
fn the_stretches_of_lanes_that_grow_apart_stay_small() {
    let most = held(100).weight(&[0]).bytes().saturating_mul(4);
    let dir = tempfile::tempdir().unwrap();
    let mut state = Fielded::new(dir.path()).unwrap().taking(most);
    let set = |into: &mut Fielded, keys: std::ops::Range<u8>, versions: Option<&Versions>| {
        for key in keys {
            into.set(&[key], Version::new(1), versions.cloned())
                .unwrap();
        }
    };
    set(&mut state, 20..24, Some(&held(100)));
    // The last two start where there is no key yet, and one loses all.
    let mut lanes = state
        .part_apart(&[vec![10], vec![22], vec![30], vec![60]])
        .unwrap();
    let [first, gone, within, next, last] = lanes.as_mut_slice() else {
        panic!("one more than there are cuts");
    };
    set(first, 0..10, Some(&held(100)));
    set(gone, 20..22, None);
    set(within, 24..30, Some(&held(100)));
    set(within, 26..30, None);
    set(next, 30..31, Some(&held(100)));
    set(last, 60..61, Some(&held(100)));
    state.unite(lanes).unwrap();
    let tallies = &state.kept.as_ref().unwrap().tallies;
    let each = tallies.stretches();
    assert!(
        each.iter()
            .all(|(_, weight)| weight.bytes() <= most && weight.keys() > 0)
    );
    assert_eq!(tallies.weight().keys(), 10 + 4 + 1 + 1);
    assert_eq!(tallies.weight(), state.tallied().weight());
    // The key at the end is in one with that before.
    assert_eq!(
        each.last().map(|(start, _)| start.as_slice()),
        Some(&[30][..])
    );
    // From here on it counts as before.
    set(&mut state, 61..70, Some(&held(100)));
    let after = &state.kept.as_ref().unwrap().tallies;
    assert_eq!(after.weight(), state.tallied().weight());
}

#[test]
fn the_stretches_of_a_state_that_grows_stay_small() {
    let most = held(100).weight(&[0]).bytes().saturating_mul(2);
    let dir = tempfile::tempdir().unwrap();
    let mut state = Fielded::new(dir.path()).unwrap().taking(most);
    for key in 0..8 {
        let versions = Some(held(100));
        state.set(&[key], Version::new(1), versions).unwrap();
    }
    let tallies = &state.kept.as_ref().unwrap().tallies;
    let each = tallies.stretches();
    assert!(each.iter().all(|(_, weight)| weight.bytes() <= most));
    assert_eq!(tallies.weight().keys(), 8);
}
