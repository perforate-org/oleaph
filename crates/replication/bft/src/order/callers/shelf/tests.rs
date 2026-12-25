//! Which chains are kept, and for how long.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use proptest::prelude::*;

use super::{CHUNK, IDLE, LAG, Number, Shelf as Sized};
use crate::view::Time;

/// How much room the shelf of the tests has.
const ROOM: usize = 1 << 20;

type Shelf = Sized<ROOM>;

fn at(seconds: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(seconds))
}

/// A chain that takes `len` bytes, told apart by `mark`.
fn chain(mark: u8, len: usize) -> Vec<u8> {
    vec![mark; len]
}

fn there_and_back(shelf: &Shelf) -> Shelf {
    let mut own = Vec::new();
    let chunks = shelf.encode(&mut own).unwrap();
    let mut reader = Reader::new(&own);
    let mut chunks = chunks.iter().map(Vec::as_slice);
    let back = Shelf::decode(&mut reader, &mut chunks).unwrap();
    reader.finish().unwrap();
    assert!(chunks.next().is_none(), "no chunk is left");
    assert_eq!(back.taken, shelf.taken);
    back
}

#[test]
fn the_idle_go_when_a_new_one_finds_no_room() {
    let mut shelf = Shelf::default();
    let quarter = ROOM.div_euclid(4);
    for mark in 0..4 {
        shelf.hear(&chain(mark, quarter), at(u64::from(mark).min(2)));
    }
    let kept = |of: &Shelf| -> Vec<u8> {
        let callers = of.pages.values().flat_map(|page| page.values());
        callers.map(|caller| caller.chain[0]).collect()
    };
    assert_eq!(kept(&shelf), [0, 1, 2, 3], "the room, full");
    // The first is heard again, later than its number says.
    shelf.hear(&chain(0, quarter), at(100));
    let soon = at(1).after(IDLE);
    shelf.hear(&chain(8, 1), soon);
    assert_eq!(kept(&shelf), [0, 1, 2, 3], "none was idle yet");
    let before = shelf.clone();
    let later = soon.after(Duration::from_nanos(1));
    shelf.hear(&chain(8, 1), later);
    assert_eq!(kept(&shelf), [0, 2, 3, 8]);
    assert_eq!(shelf.taken, 3 * quarter + 1);
    // Two are idle at once, and both go for one that needs one's room.
    shelf.hear(&chain(9, quarter), at(3).after(IDLE));
    assert_eq!(kept(&shelf), [0, 8, 9]);
    shelf.hear(&chain(7, ROOM + 1), at(3).after(IDLE));
    assert_eq!(kept(&shelf), [0, 8, 9], "it would not fit alone");
    assert_eq!(kept(&before), [0, 1, 2, 3], "a copy stays as it was");
}

#[test]
fn a_chain_lasts_from_when_its_caller_was_last_written_down() {
    let mut shelf = Shelf::default();
    let own = chain(1, 10);
    let lasts = |of: &Shelf, expiry| of.lasting(&own, expiry).is_some();
    assert!(!lasts(&shelf, at(0)), "not heard");
    shelf.hear(&own, at(0));
    assert!(lasts(&shelf, Time::ZERO.after(IDLE)));
    let first = shelf.clone();
    shelf.hear(&own, Time::ZERO.after(LAG));
    assert!(Arc::ptr_eq(&shelf.pages, &first.pages), "a minute at most");
    shelf.hear(&own, at(61));
    assert!(lasts(&shelf, at(61).after(IDLE)));
    assert!(!lasts(&shelf, at(62).after(IDLE)));
    assert_ne!(shelf, first, "heard later");
    assert_eq!(shelf.next, first.next);
    assert_eq!(shelf.chain(Number(0)), Some(&own[..].into()));
    assert_eq!(shelf.chain(Number(1)), None);
}

#[test]
fn a_change_copies_one_page_and_makes_one_new_chunk() {
    let mut shelf = Shelf::default();
    // Two pages, and one chain of the next.
    let own = |number: u16| [&number.to_le_bytes()[..], b"chain"].concat();
    for number in 0..257 {
        shelf.hear(&own(number), at(0));
    }
    let before = shelf.clone();
    let chunks = before.encode(&mut Vec::new()).unwrap();
    assert_eq!(chunks.len(), 3, "a page starts a chunk");
    shelf.hear(&own(200), at(100));
    let shared = |page| Arc::ptr_eq(&shelf.pages[&page], &before.pages[&page]);
    assert_eq!([0, 1, 2].map(shared), [true, false, true]);
    shelf.forget(Number(3));
    let now = shelf.encode(&mut Vec::new()).unwrap();
    assert_ne!(now[0], chunks[0]);
    assert_eq!(now[1..], chunks[1..]);
    shelf.forget(Number(256));
    assert_eq!(shelf.pages.len(), 2, "no page is empty");
    assert_eq!(there_and_back(&shelf), shelf);
}

#[test]
fn the_chains_go_in_chunks_and_what_does_not_add_up_is_refused() {
    let mut shelf = Shelf::default();
    assert_eq!(there_and_back(&shelf), shelf, "none");
    for mark in 0..5 {
        shelf.hear(&chain(mark, CHUNK.div_euclid(2)), at(u64::from(mark)));
    }
    let mut own = Vec::new();
    assert_eq!(shelf.encode(&mut own).unwrap().len(), 3);
    assert_eq!(there_and_back(&shelf), shelf);
    let mut full = Shelf::default();
    full.hear(&chain(0, CHUNK.saturating_sub(4)), at(0));
    full.hear(&chain(1, 1), at(1));
    assert_eq!(full.encode(&mut own).unwrap().len(), 2, "a chunk is full");
    let read = |next: u64, numbers: &[u64], chunk: &[u8]| {
        let mut listed = next.to_le_bytes().to_vec();
        listed.extend(u32::try_from(numbers.len()).unwrap().to_le_bytes());
        for number in numbers {
            listed.extend(number.to_le_bytes());
            listed.extend([0; 8]);
        }
        Shelf::decode(&mut Reader::new(&listed), &mut std::iter::once(chunk)).map(drop)
    };
    let two = [1, 0, 0, 0, 5, 1, 0, 0, 0, 6];
    assert_eq!(read(2, &[0, 1], &two), Ok(()));
    assert_eq!(read(1, &[0, 1], &two), Err(DecodeError::Invalid), "ahead");
    assert_eq!(read(2, &[1, 1], &two), Err(DecodeError::Invalid), "twice");
    assert_eq!(read(3, &[0], &two), Err(DecodeError::Trailing), "one more");
    assert_eq!(read(3, &[0, 1, 2], &two), Err(DecodeError::Truncated));
}

proptest! {
    /// However callers come and go, a chain is kept for as long as it was
    /// said to last, no number is given twice, and a shelf read back from a
    /// checkpoint goes on alike.
    #[test]
    fn a_chain_is_kept_for_as_long_as_it_was_to_last(
        heard in proptest::collection::vec((0_u8..12, 0_u64..600), 1..40),
        lifetime in 1_u64..1200,
    ) {
        let len = ROOM.div_euclid(5);
        let mut shelf = Shelf::default();
        let mut now = 0_u64;
        let mut lasting: Vec<(u64, Number, u8)> = Vec::new();
        let mut given: BTreeMap<Number, u8> = BTreeMap::new();
        for (mark, passed) in heard {
            now = now.saturating_add(passed);
            let mut back = there_and_back(&shelf);
            shelf.hear(&chain(mark, len), at(now));
            back.hear(&chain(mark, len), at(now));
            prop_assert!(back == shelf, "alike");
            prop_assert!(shelf.taken <= ROOM);
            for (number, caller) in shelf.pages.values().flat_map(|page| page.iter()) {
                let its = caller.chain[0];
                prop_assert_eq!(*given.entry(*number).or_insert(its), its);
            }
            lasting.retain(|(expiry, ..)| *expiry >= now);
            for (_, number, its) in &lasting {
                prop_assert!(shelf.chain(*number) == Some(&chain(*its, len).into()));
            }
            let expiry = now.saturating_add(lifetime);
            if let Some(number) = shelf.lasting(&chain(mark, len), at(expiry)) {
                lasting.push((expiry, number, mark));
            }
        }
    }
}
