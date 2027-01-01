use super::{Held, MOST, Pages, Read, Slot};
use crate::testing::TestDb;
use crate::{Error, Refusal};
use oleaph_data::{Format, Map};

fn held(bytes: &[u8]) -> Held {
    Held::new(Format::FIRST, bytes.to_vec())
}

#[test]
fn what_was_read_of_a_dropped_page_is_forgotten() {
    let mut db = TestDb::new();
    let pages = Pages::of(Map::named("pages"));
    let put = vec![
        (Slot::Page(1), held(&[1])),
        (Slot::Page(2), held(&[2])),
        (Slot::Extent, held(&[3])),
    ];
    let left = db.update(|_| {
        pages.put(put, None)?;
        pages.drop_all(&(0..2)).map_err(Refusal::from)?;
        let slots = [Slot::Page(1), Slot::Page(2), Slot::Extent];
        slots
            .into_iter()
            .map(|slot| pages.get(slot))
            .collect::<Result<Vec<_>, Error>>()
    });
    assert_eq!(left.unwrap(), [held(&[]), held(&[2]), held(&[3])]);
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
        read.hold(b"v", Slot::Page(0), held(&[9]));
        for page in 0..most {
            read.hold(b"v", Slot::Page(page), held(&[times]));
        }
        assert_eq!(read.held(b"v", Slot::Page(0)), Some(&held(&[times])));
        assert_eq!(read.held(b"w", Slot::Page(0)), None);
        read.forget(b"v", &(0..most));
        assert_eq!(read.held(b"v", Slot::Page(0)), None);
    }
    for page in 0..=most {
        read.hold(b"v", Slot::Page(page), held(&[1]));
    }
    assert_eq!(read.held(b"v", Slot::Page(0)), None);
    assert_eq!(read.held(b"v", Slot::Page(most)), Some(&held(&[1])));
}

#[test]
fn a_page_says_which_format_it_is_in() {
    let mut db = TestDb::new();
    let map = Map::<u32, Vec<u8>>::named("pages");
    let pages = Pages::of(map.clone());
    let put = [
        (0, held(b"\xC1a\0")),
        (1, held(b"a\0")),
        (2, Held::new(Format::new(3), b"a\0".to_vec())),
        (3, Held::new(Format::new(3), vec![0; 9])),
    ];
    let slots = put.iter().cloned();
    let slots = slots.map(|(page, held)| (Slot::Page(page), held)).collect();
    db.update(|_| pages.put(slots, None)).unwrap();
    // As a value of the first format would be read, whose bytes these are.
    let every = Map::<oleaph_data::Raw, Vec<u8>>::whole();
    let kept = db.query(|query| query.range(&every, &.., 9)).unwrap();
    let kept: Vec<_> = kept.iter().map(|(_, kept)| kept.as_slice()).collect();
    assert_eq!(kept, [&b"\xC1\x01\xC1a"[..], b"a", b"\xC1\x03a"]);
    for (page, held) in put {
        let read = db.query(|_| pages.get(Slot::Page(page))).unwrap();
        assert_eq!(read, held, "{page}");
    }
    let broken = db.update(|to| to.put(&every, &oleaph_data::Raw::new(map.key(&0)), &vec![0xC1]));
    let _was = broken.unwrap();
    let read = db.query(|_| pages.get(Slot::Page(0)));
    assert_eq!(read, Err(oleaph_data::Malformed::Mark.into()));
}
