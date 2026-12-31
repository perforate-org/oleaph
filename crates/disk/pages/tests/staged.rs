//! A staged checkpoint keeps the one before it until it is settled, so
//! that a space opens at whichever another space's checkpoint names.
#![expect(clippy::unwrap_used, reason = "test code: a failure should panic")]

use oleaph_pages::{Install, PageId, Pages, PagesError};

/// A space with page 1 holding `1` as checkpoint 1, and `2` staged as
/// checkpoint 2.
fn staged(dir: &std::path::Path) -> Pages {
    let mut pages = Pages::open(dir).unwrap();
    assert_eq!(pages.checkpoint(), None, "none yet");
    pages.write(PageId::new(1)).unwrap()[0] = 1;
    let written = pages.freeze(b"one".to_vec()).unwrap().write().unwrap();
    pages
        .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
        .unwrap();
    pages.write(PageId::new(1)).unwrap()[0] = 2;
    let second = pages.freeze(b"two".to_vec()).unwrap().write().unwrap();
    pages
        .adopt(pages.installing(Install::Staged(second)).unwrap())
        .unwrap();
    pages
}

#[test]
fn a_staged_checkpoint_is_taken_back_when_the_one_before_is_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    drop(staged(dir.path()));
    let pages = Pages::open_at(dir.path(), 1).unwrap();
    assert_eq!(pages.read(PageId::new(1)).unwrap()[0], 1);
    assert_eq!(pages.checkpoint().unwrap().seq(), 1);
    assert_eq!(pages.checkpoint().unwrap().meta(), b"one");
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
    assert_eq!(pages.checkpoint().unwrap().meta(), b"two");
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
    pages.adopt(pages.settling().unwrap().unwrap()).unwrap();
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

#[test]
fn a_merge_that_began_before_leaves_what_a_staged_checkpoint_keeps() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    let checkpoint = |space: &mut Pages, at: u8| {
        space.write(PageId::new(1)).unwrap()[0] = at;
        space.freeze(vec![at]).unwrap().write().unwrap()
    };
    let mut at = 0;
    let merging = loop {
        at += 1;
        let written = checkpoint(&mut pages, at);
        pages
            .adopt(pages.installing(Install::Checkpoint(written)).unwrap())
            .unwrap();
        if let Some(merging) = pages.merging() {
            break merging;
        }
    };
    let next = checkpoint(&mut pages, at + 1);
    pages
        .adopt(pages.installing(Install::Staged(next)).unwrap())
        .unwrap();
    // The other space never came to name the next.
    pages
        .adopt(
            pages
                .installing(Install::Merge(merging.write().unwrap()))
                .unwrap(),
        )
        .unwrap();
    drop(pages);
    let opened = Pages::open_at(dir.path(), at.into()).unwrap();
    assert_eq!(opened.read(PageId::new(1)).unwrap()[0], at);
}

#[test]
fn a_fork_of_a_staged_space_stages_nothing_itself() {
    let dir = tempfile::tempdir().unwrap();
    let pages = staged(&dir.path().join("from"));
    let into = Pages::open(&dir.path().join("into")).unwrap();
    let mut fork = pages.fork(into).unwrap();
    assert!(fork.settling().unwrap().is_none());
    assert!(fork.freeze(Vec::new()).is_some(), "it checkpoints at once");
}

#[test]
fn a_list_that_another_came_before_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = staged(dir.path());
    let first = pages.settling().unwrap().unwrap();
    let second = pages.settling().unwrap().unwrap();
    pages.adopt(first).unwrap();
    let told = pages.listed(second.write().unwrap());
    assert!(matches!(told, Err(PagesError::Stale)));
}

/// The disk may hold the list of a checkpoint given up, whose files the next
/// one's writing leaves behind.
#[test]
fn a_first_checkpoint_given_up_is_not_opened_at() {
    let dir = tempfile::tempdir().unwrap();
    let mut pages = Pages::open(dir.path()).unwrap();
    pages.write(PageId::new(1)).unwrap()[0] = 1;
    let written = pages.freeze(b"one".to_vec()).unwrap().write().unwrap();
    let untold = pages.installing(Install::Checkpoint(written)).unwrap();
    drop(untold.write().unwrap());
    assert!(Pages::is_checkpointed_at(dir.path()));
    pages.thaw();
    drop(pages.freeze(b"two".to_vec()).unwrap().write().unwrap());
    assert!(!Pages::is_checkpointed_at(dir.path()), "it names none");
    drop(pages);
    assert_eq!(Pages::open(dir.path()).unwrap().checkpoint(), None);
}
