use super::{MOST, Pages, Read, Slot};
use crate::testing::TestDb;
use crate::{Error, Refusal};
use oleaph_data::Map;

#[test]
fn what_was_read_of_a_dropped_page_is_forgotten() {
    let mut db = TestDb::new();
    let pages = Pages::of(Map::named("pages"));
    let put = vec![
        (Slot::Page(1), vec![1]),
        (Slot::Page(2), vec![2]),
        (Slot::Extent, vec![3]),
    ];
    let held = db.update(|_| {
        let answered = pages
            .put(put, None)
            .and_then(|()| pages.drop_all(&(0..2)))
            .and_then(|()| {
                let slots = [Slot::Page(1), Slot::Page(2), Slot::Extent];
                slots.into_iter().map(|slot| pages.get(slot)).collect()
            });
        Ok::<Vec<_>, Error>(answered.map_err(Refusal::from)?)
    });
    assert_eq!(held.unwrap(), [vec![], vec![2], vec![3]]);
    let first = |range| db.query(|_| pages.first(&range));
    assert_eq!(first(0..9), Ok(Some(2)));
    assert_eq!(first(3..9), Ok(None));
}

#[test]
fn so_many_pages_are_remembered_and_no_more() {
    let mut read = Read::new();
    let most = u32::try_from(MOST).unwrap();
    for times in 0..2 {
        // The same page once more takes no more room.
        read.hold(b"v", Slot::Page(0), vec![9]);
        for page in 0..most {
            read.hold(b"v", Slot::Page(page), vec![times]);
        }
        assert_eq!(read.held(b"v", Slot::Page(0)), Some(&[times][..]));
        assert_eq!(read.held(b"w", Slot::Page(0)), None);
        read.forget(b"v", &(0..most));
        assert_eq!(read.held(b"v", Slot::Page(0)), None);
    }
    for page in 0..=most {
        read.hold(b"v", Slot::Page(page), vec![1]);
    }
    assert_eq!(read.held(b"v", Slot::Page(0)), None);
    assert_eq!(read.held(b"v", Slot::Page(most)), Some(&[1][..]));
}
