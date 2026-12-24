//! Journal records longer than one record of the write-ahead log holds.
//!
//! The entries of one write, or those after a snapshot, may take more
//! bytes together than a record of the write-ahead log. Such a journal
//! record is written as several of them, one after another: the first
//! piece, those between, and the last. It counts once its last piece is
//! there, so a crash leaves all of it or nothing, as with a short one.
//! The pieces of a record go in one batch, which the log keeps in one
//! segment: purging segments leaves no piece without those before it.

use std::borrow::Cow;

const FIRST: u8 = 4;
const NEXT: u8 = 5;
const LAST: u8 = 6;

/// `record` as payloads of the write-ahead log, each of at most `most`
/// bytes, two at least.
pub(super) fn split(record: Vec<u8>, most: usize) -> Vec<Vec<u8>> {
    if record.len() <= most {
        return vec![record];
    }
    let mut pieces: Vec<Vec<u8>> = Vec::new();
    for held in record.chunks(most.saturating_sub(1).max(1)) {
        let tag = if pieces.is_empty() { FIRST } else { NEXT };
        pieces.push([&[tag], held].concat());
    }
    if let Some(tag) = pieces.last_mut().and_then(|piece| piece.first_mut()) {
        *tag = LAST;
    }
    pieces
}

/// The pieces read so far of a journal record.
#[derive(Debug, Default)]
pub(super) struct Pieces(Option<Vec<u8>>);

/// What a payload of the write-ahead log came to.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Read<'a> {
    /// A journal record.
    Whole(Cow<'a, [u8]>),
    /// A piece of one whose last piece is still to come.
    Part,
    /// A piece of one whose first piece is not there.
    Stray,
}

impl Pieces {
    /// Reads the next payload. A record that no last piece followed was
    /// never whole: whatever comes after it takes its place.
    pub(super) fn read<'a>(&mut self, payload: &'a [u8]) -> Read<'a> {
        let begun = self.0.take();
        match payload.split_first() {
            Some((&FIRST, held)) => {
                self.0 = Some(held.to_vec());
                Read::Part
            }
            Some((&tag @ (NEXT | LAST), held)) => {
                let Some(mut record) = begun else {
                    return Read::Stray;
                };
                record.extend_from_slice(held);
                if tag == LAST {
                    return Read::Whole(Cow::Owned(record));
                }
                self.0 = Some(record);
                Read::Part
            }
            Some(_) | None => Read::Whole(Cow::Borrowed(payload)),
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Pieces, Read, split};

    /// The journal records that `payloads` hold.
    fn joined(payloads: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let mut pieces = Pieces::default();
        payloads
            .iter()
            .filter_map(|payload| match pieces.read(payload) {
                Read::Whole(record) => Some(record.into_owned()),
                Read::Part | Read::Stray => None,
            })
            .collect()
    }

    proptest! {
        #[test]
        fn a_record_in_pieces_reads_back(
            held in proptest::collection::vec(any::<u8>(), 0..64),
            most in 2_usize..20,
        ) {
            // The tag of a record that is no piece.
            let record = [vec![1], held].concat();
            let pieces = split(record.clone(), most);
            prop_assert!(pieces.iter().all(|piece| piece.len() <= most));
            prop_assert_eq!(pieces.len() > 1, record.len() > most);
            prop_assert_eq!(joined(&pieces), vec![record]);
        }
    }

    #[test]
    fn a_record_cut_short_gives_way_to_the_next() {
        let mut payloads = split(vec![1; 10], 4);
        let _lost = payloads.pop();
        for next in [vec![2], vec![3; 10]] {
            let after = [payloads.clone(), split(next.clone(), 4)].concat();
            assert_eq!(joined(&after), vec![next], "the one cut short is gone");
        }
    }

    #[test]
    fn a_piece_without_its_first_is_no_record() {
        for piece in split(vec![1; 10], 4).split_off(1) {
            assert_eq!(Pieces::default().read(&piece), Read::Stray);
        }
    }
}
