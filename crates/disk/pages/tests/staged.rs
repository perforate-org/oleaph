//! A staged checkpoint keeps the one before it until it is settled, so
//! that a space opens at whichever another space's checkpoint names.
#![expect(clippy::unwrap_used, reason = "test code: a failure should panic")]

use oleaph_pages::{PageId, Pages, PagesError};

/// A space with page 1 holding `1` as checkpoint 1, and `2` staged as
/// checkpoint 2.
fn staged(dir: &std::path::Path) -> Pages {
    let mut pages = Pages::open(dir).unwrap();
    pages.write(PageId::new(1)).unwrap()[0] = 1;
    let written = pages.freeze(b"one".to_vec()).unwrap().write().unwrap();
    pages.install(written).unwrap();
    pages.write(PageId::new(1)).unwrap()[0] = 2;
    let second = pages.freeze(b"two".to_vec()).unwrap().write().unwrap();
    pages.stage(second).unwrap();
    pages
}

#[test]
fn a_staged_checkpoint_is_taken_back_when_the_one_before_is_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    drop(staged(dir.path()));
    let pages = Pages::open_at(dir.path(), 1).unwrap();
    assert_eq!(pages.read(PageId::new(1)).unwrap()[0], 1);
    assert_eq!(pages.checkpoint().seq(), 1);
    assert_eq!(pages.seq(), 1);
    assert_eq!(pages.checkpoint().meta(), b"one");
    drop(pages);
    let again = Pages::open_at(dir.path(), 1).unwrap();
    assert_eq!(
        again.read(PageId::new(1)).unwrap()[0],
        1,
        "taken back for good"
    );
}

#[test]
fn a_staged_checkpoint_is_settled_when_it_is_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    drop(staged(dir.path()));
    let mut pages = Pages::open_at(dir.path(), 2).unwrap();
    assert_eq!(pages.read(PageId::new(1)).unwrap()[0], 2);
    assert_eq!(pages.checkpoint().meta(), b"two");
    assert!(
        pages.freeze(Vec::new()).is_some(),
        "settled, it checkpoints again"
    );
    drop(pages);
    assert!(matches!(
        Pages::open_at(dir.path(), 1),
        Err(PagesError::Unmatched { held: 2, wanted: 1 })
    ));
}

#[test]
fn nothing_is_frozen_or_merged_until_a_staged_checkpoint_settles() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = staged(dir.path());
    assert!(pages.freeze(Vec::new()).is_none());
    assert!(pages.merging().is_none());
    pages.settle().unwrap();
    assert!(pages.freeze(Vec::new()).is_some());
    drop(pages);
    assert!(matches!(
        Pages::open_at(dir.path(), 1),
        Err(PagesError::Unmatched { held: 2, wanted: 1 })
    ));
}

#[test]
fn a_space_opens_only_at_its_checkpoints() {
    let dir = tempfile::tempdir().unwrap();
    drop(staged(dir.path()));
    assert!(matches!(
        Pages::open_at(dir.path(), 3),
        Err(PagesError::Unmatched { held: 2, wanted: 3 })
    ));
    assert!(matches!(
        Pages::open_at(dir.path(), 0),
        Err(PagesError::Unmatched { held: 2, wanted: 0 })
    ));
}
