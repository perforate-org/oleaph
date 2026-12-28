use proptest::prelude::*;

use super::{Page, Place, ROOM, put_varint, varint};

#[test]
fn a_length_takes_no_more_bytes_than_it_needs() {
    let laid = |value| {
        let mut out = Vec::new();
        put_varint(value, &mut out);
        out
    };
    assert_eq!(laid(0), [0]);
    assert_eq!(laid(127), [127]);
    assert_eq!(laid(128), [0x80, 1]);
    assert_eq!(laid(u64::MAX).len(), 10);
}

#[test]
fn a_page_encodes_as_its_layout_says() {
    let mut page = Page::new(0x0102);
    assert_eq!(page.run_on(b"end"), b"");
    assert_eq!(page.add(b"ab", 7), Some(&b""[..]));
    assert_eq!(page.add(b"\0", 7 + 300), Some(&b""[..]));
    let head = b"\x02\x01\0\0\0\0\0\0\x02\0\x03\0\x0B\0\x07\0\0\0\0\0\0\0\x33\x01\0\0\0\0\0\0";
    let encoded = [&head[..], b"end\x02\0ab\x01\xAC\x02\0"].concat();
    assert_eq!(page.encode(), encoded);
    assert_eq!(Page::decode(&encoded), Some(page.clone()));
    let kept = encoded.strip_suffix(b"\0").unwrap();
    assert_eq!(Page::decode(kept), Some(page), "the zeros it ends in");
    assert_eq!(Page::decode(b""), None);
}

#[test]
fn a_record_too_long_for_its_page_runs_on() {
    let mut page = Page::new(5);
    let bytes = vec![7; ROOM + 10];
    let rest = page.add(&bytes, 1).unwrap();
    assert_eq!(rest.len(), 10 + 3, "a length of two bytes, and one of time");
    assert_eq!(page.add(b"", 1), None, "it is full");
    let (mut record, after) = page.read(page.start()).unwrap();
    assert!(!record.is_whole());
    assert_eq!((after.number(), after.at()), (6, ROOM));
    let mut next = Page::new(6);
    assert_eq!(next.run_on(rest), b"");
    assert_eq!((next.start(), next.next()), (Place::new(6, 13), 6));
    record.read_on(&next);
    assert!(record.is_whole());
    assert_eq!((record.number(), record.came()), (5, 1));
    assert_eq!(record.into_bytes(), bytes);
}

#[test]
fn a_page_takes_records_up_to_its_last_byte() {
    let mut page = Page::new(0);
    let bytes = vec![1; ROOM - 5];
    assert_eq!(page.add(&bytes, 1), Some(&b""[..]));
    assert_eq!(page.add(b"", 1), Some(&b""[..]), "two bytes are left");
    assert_eq!(page.add(b"", 1), None);
    assert_eq!(page.encode().len(), 4096);
}

proptest! {
    #[test]
    fn varints_are_read_back(value in prop_oneof![any::<u64>(), 0..300_u64]) {
            let mut bytes = Vec::new();
            put_varint(value, &mut bytes);
            bytes.push(9);
            let mut rest = bytes.as_slice();
            prop_assert_eq!(varint(&mut rest), Some(value));
            prop_assert_eq!(rest, [9]);
    }

    #[test]
    fn bytes_that_are_no_page_are_told(held: Vec<u8>, at in 0..99_usize) {
        if let Some(page) = Page::decode(&held) {
            let _read = page.read(Place::new(0, at));
        }
        let _value = varint(&mut held.as_slice());
    }
}
