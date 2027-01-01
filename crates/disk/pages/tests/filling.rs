//! A space that is being filled.
#![expect(clippy::unwrap_used, reason = "test code: a failure should panic")]

use oleaph_pages::{Install, PageId, Pages};

/// Installs a checkpoint of `pages` with page `page` written.
fn checkpoint(pages: &mut Pages, page: u8) {
    pages.write(PageId::new(u64::from(page))).unwrap()[0] = page;
    let written = pages.freeze(vec![page]).unwrap().write().unwrap();
    let installing = pages.installing(Install::Checkpoint(written)).unwrap();
    pages.adopt(installing).unwrap();
}

/// Carries out the merge that is due.
fn merge(pages: &mut Pages) {
    let merged = pages.merging().unwrap().write().unwrap();
    let installing = pages.installing(Install::Merge(merged)).unwrap();
    pages.adopt(installing).unwrap();
}

#[test]
fn a_space_being_filled_is_folded_once_it_is_opened_again() {
    let dir = tempfile::tempdir().unwrap();
    let files = |kind: &str| {
        let names = dir.path().read_dir().unwrap();
        let names = names.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        names.filter(|name| name.ends_with(kind)).count()
    };
    let mut pages = Pages::fill(dir.path()).unwrap();
    for page in 1..64 {
        checkpoint(&mut pages, page);
        assert!(pages.merging().is_none(), "after {page}");
    }
    checkpoint(&mut pages, 64);
    merge(&mut pages);
    assert_eq!((files("overlay"), files("base")), (1, 0), "many are one");
    checkpoint(&mut pages, 65);
    assert!(pages.merging().is_none());
    drop(pages);

    let mut opened = Pages::open(dir.path()).unwrap();
    merge(&mut opened);
    assert_eq!((files("overlay"), files("base")), (0, 1), "folded");
    for page in 1..=65_u8 {
        let read = opened.read(PageId::new(u64::from(page))).unwrap();
        assert_eq!(read[0], page);
    }
}
