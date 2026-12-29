//! What makes a value out of the one written over it.
//!
//! ```text
//! patch: edit*
//! edit:  copied | dropped | put | bytes [put]
//! count: a byte, or 255 and u32 little-endian
//! ```
//!
//! An edit copies bytes of the newer value, then puts its own in place of
//! those it drops. What is left of the newer value after the last edit is
//! copied too. So a value of which a few bytes changed takes a few bytes.

use oleaph_codec::{DecodeError, Reader};

/// The shortest value that has a patch: one of a shorter value saves little.
const SHORTEST: usize = 64;

/// The bytes compared at once: two changes nearer than that make one edit.
const WORD: usize = 8;

/// The count that says a `u32` follows.
const LONG: u8 = u8::MAX;

/// The patch that makes `older` out of `newer`, if it takes at most half of
/// what `older` does. It depends on the two alone.
pub(super) fn between(newer: &[u8], older: &[u8]) -> Option<Box<[u8]>> {
    if older.len() < SHORTEST {
        return None;
    }
    let start = shared(newer, older);
    let (newer, older) = (newer.get(start..)?, older.get(start..)?);
    let end = shared_end(newer, older);
    let newer = newer.get(..newer.len().checked_sub(end)?)?;
    let older_changed = older.get(..older.len().checked_sub(end)?)?;
    let most = start.saturating_add(older.len()).div_euclid(2);
    let mut patch = Vec::new();
    if newer.len() == older_changed.len() {
        replace(&mut patch, start, (newer, older_changed))?;
    } else {
        edit(&mut patch, start, newer.len(), older_changed)?;
    }
    (patch.len() <= most).then(|| patch.into_boxed_slice())
}

/// Puts the edits that make `older` out of `newer`, which are as long, after
/// `copied` bytes: `None` when a count is past `u32`.
fn replace(patch: &mut Vec<u8>, mut copied: usize, (newer, older): (&[u8], &[u8])) -> Option<()> {
    let words = newer.chunks(WORD).zip(older.chunks(WORD));
    // Where the bytes that differ, up to the word at hand, begin.
    let mut run: Option<usize> = None;
    let mut at = 0_usize;
    for (new, old) in words {
        if new == old {
            if let Some(start) = run.take() {
                edit(patch, copied, at.checked_sub(start)?, older.get(start..at)?)?;
                copied = 0;
            }
            copied = copied.checked_add(new.len())?;
        } else if run.is_none() {
            run = Some(at);
        }
        at = at.checked_add(new.len())?;
    }
    if let Some(start) = run {
        edit(patch, copied, at.checked_sub(start)?, older.get(start..)?)?;
    }
    Some(())
}

/// Puts one edit: `None` when a count is past `u32`.
fn edit(patch: &mut Vec<u8>, copied: usize, dropped: usize, put: &[u8]) -> Option<()> {
    for count in [copied, dropped, put.len()] {
        match u8::try_from(count) {
            Ok(short) if short != LONG => patch.push(short),
            _ => {
                patch.push(LONG);
                patch.extend_from_slice(&u32::try_from(count).ok()?.to_le_bytes());
            }
        }
    }
    patch.extend_from_slice(put);
    Some(())
}

/// How many bytes `a` and `b` begin with alike.
fn shared(a: &[u8], b: &[u8]) -> usize {
    let (words, _) = a.as_chunks::<WORD>();
    let start = alike(words, b.as_chunks::<WORD>().0).saturating_mul(WORD);
    start.saturating_add(alike(a.iter().skip(start), b.iter().skip(start)))
}

/// How many bytes `a` and `b` end with alike.
fn shared_end(a: &[u8], b: &[u8]) -> usize {
    let (_, words) = a.as_rchunks::<WORD>();
    let end = alike(words.iter().rev(), b.as_rchunks::<WORD>().1.iter().rev());
    let end = end.saturating_mul(WORD);
    end.saturating_add(alike(a.iter().rev().skip(end), b.iter().rev().skip(end)))
}

/// How many of `these` and `others` are alike up to the first that differ.
fn alike<T: PartialEq>(
    these: impl IntoIterator<Item = T>,
    others: impl IntoIterator<Item = T>,
) -> usize {
    let pairs = these.into_iter().zip(others);
    pairs.take_while(|(this, other)| this == other).count()
}

/// Makes `value`, the newer one, the older one that `patch` was made for.
///
/// # Errors
///
/// When `patch` was made for another value, or is none: `value` is then of no
/// use.
pub(super) fn apply(patch: &[u8], value: &mut Vec<u8>) -> Result<(), DecodeError> {
    let mut reader = Reader::new(patch);
    let mut at = 0_usize;
    while reader.remaining() > 0 {
        let edit = Edit::read(&mut reader)?;
        let start = at.checked_add(edit.copied).ok_or(DecodeError::Invalid)?;
        let end = start
            .checked_add(edit.dropped)
            .ok_or(DecodeError::Invalid)?;
        let changed = value.get_mut(start..end).ok_or(DecodeError::Invalid)?;
        if changed.len() == edit.put.len() {
            changed.copy_from_slice(edit.put);
        } else {
            drop(value.splice(start..end, edit.put.iter().copied()));
        }
        at = start
            .checked_add(edit.put.len())
            .ok_or(DecodeError::Invalid)?;
    }
    Ok(())
}

/// One edit of a patch.
struct Edit<'a> {
    copied: usize,
    dropped: usize,
    put: &'a [u8],
}

impl<'a> Edit<'a> {
    /// Reads the edit that `reader` is at.
    fn read(reader: &mut Reader<'a>) -> Result<Self, DecodeError> {
        let mut count = || match reader.read::<u8>()? {
            LONG => usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid),
            short => Ok(usize::from(short)),
        };
        let (copied, dropped, put) = (count()?, count()?, count()?);
        Ok(Self {
            copied,
            dropped,
            put: reader.take(put)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{SHORTEST, apply, between, shared, shared_end};

    /// `newer` after `patch`.
    fn patched(patch: &[u8], newer: &[u8]) -> Vec<u8> {
        let mut value = newer.to_vec();
        apply(patch, &mut value).unwrap();
        value
    }

    /// A value, and the same after some of its bytes were changed, put in or
    /// taken out.
    fn values() -> impl Strategy<Value = (Vec<u8>, Vec<u8>)> {
        let change = (
            any::<prop::sample::Index>(),
            0..20_usize,
            prop::collection::vec(any::<u8>(), 0..20),
        );
        let changes = prop::collection::vec(change, 0..5);
        (prop::collection::vec(0..4_u8, 0..700), changes).prop_map(|(value, changes)| {
            let mut other = value.clone();
            for (at, dropped, put) in changes {
                let start = at.index(other.len().saturating_add(1));
                let end = start.saturating_add(dropped).min(other.len());
                drop(other.splice(start..end, put));
            }
            (value, other)
        })
    }

    proptest! {
        #[test]
        fn a_patch_makes_the_older_value(values in values()) {
            for (newer, older) in [(&values.0, &values.1), (&values.1, &values.0)] {
                if let Some(patch) = between(newer, older) {
                    prop_assert_eq!(&patched(&patch, newer), older);
                    prop_assert!(patch.len() <= older.len().div_euclid(2));
                }
            }
        }

        #[test]
        fn a_patch_of_anything_never_panics(
            patch in prop::collection::vec(any::<u8>(), 0..40),
            mut value in prop::collection::vec(any::<u8>(), 0..40),
        ) {
            let _applied = apply(&patch, &mut value);
        }

        #[test]
        fn what_is_shared_is_counted((a, b) in values()) {
            let start = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
            prop_assert_eq!(shared(&a, &b), start);
            let end = a.iter().rev().zip(b.iter().rev()).take_while(|(a, b)| a == b).count();
            prop_assert_eq!(shared_end(&a, &b), end);
        }
    }

    #[test]
    fn a_patch_holds_what_changed_alone() {
        let newer = [7; 4096];
        let mut older = newer;
        assert_eq!(
            between(&newer, &older).as_deref(),
            Some([].as_slice()),
            "nothing"
        );
        older[1000] = 8;
        let first = [255, 232, 3, 0, 0, 1, 1, 8];
        assert_eq!(
            between(&newer, &older).as_deref(),
            Some(first.as_slice()),
            "one byte"
        );
        older[3000] = 9;
        let patch = between(&newer, &older).unwrap();
        assert!(
            patch.len() < 32,
            "two far apart are two edits: {}",
            patch.len()
        );
        assert_eq!(patched(&patch, &newer), older);
    }

    #[test]
    fn a_value_put_at_the_end_is_taken_off_again() {
        let older: Vec<u8> = (0..200).collect();
        let newer = [older.as_slice(), &[1; 300]].concat();
        let patch = between(&newer, &older).unwrap();
        assert_eq!(patch.as_ref(), [200, 255, 44, 1, 0, 0, 0]);
        assert_eq!(patched(&patch, &newer), older);
    }

    #[test]
    fn a_short_value_or_one_that_changed_for_the_most_part_has_none() {
        assert_eq!(between(&[1; SHORTEST], &[1; SHORTEST - 1]), None);
        assert!(between(&[1; SHORTEST], &[1; SHORTEST]).is_some());
        assert_eq!(between(&[1; 200], &[2; 200]), None);
        assert_eq!(between(&[], &[2; 200]), None);
        let half = [[2; 97].as_slice(), &[1; 103]].concat();
        assert!(between(&[1; 200], &half).is_some(), "100 of 200");
        let more = [[2; 98].as_slice(), &[1; 102]].concat();
        assert_eq!(between(&[1; 200], &more), None, "101 of 200");
    }

    #[test]
    fn a_patch_of_another_value_is_refused() {
        let patch = between(&[7; 200], &[[7; 150].as_slice(), &[8; 50]].concat()).unwrap();
        assert!(apply(&patch, &mut vec![7; 199]).is_err());
        assert!(apply(&[1], &mut vec![7; 9]).is_err(), "cut short");
    }

    #[test]
    fn a_count_too_long_for_a_byte_is_read_back() {
        for len in 254..=256 {
            // Copied, dropped and put, each of `len`.
            let newer = [vec![1; len], vec![2; len], vec![3; 999]].concat();
            let older = [vec![1; len], vec![4; len], vec![3; 999]].concat();
            let patch = between(&newer, &older).unwrap();
            assert_eq!(patched(&patch, &newer), older, "{len}");
        }
    }
}
