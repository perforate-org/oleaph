//! Which format a value in an app's area is kept in.
//!
//! An app that changes the format of its data keeps values of both formats
//! for a while. So a value says which one it is in, by the number of the
//! change that made it:
//!
//! ```text
//! value of the first format = its bytes
//! value of another          = 0xC1 | number LEB128 | its bytes
//! ```
//!
//! No UTF-8 text has the byte `0xC1`, so neither text, JSON nor an integer in
//! decimal begins with it. Bytes of the first format that do are kept
//! with the number 1 before them: each value says one format, and no value of
//! one app is read as something that another one wrote.

use crate::error::Malformed;
use crate::format::Format;

/// What a value that says its format begins with.
const MARK: u8 = 0xC1;

/// The bit of a byte of the number that says that another one follows.
const MORE: u8 = 0x80;

/// The most bytes that a number takes, seven of its bits each.
const LONGEST: usize = 5;

/// `bytes`, a value in `format`, as an app's area keeps them.
#[must_use]
pub fn marked(format: Format, bytes: Vec<u8>) -> Vec<u8> {
    let mut marked = mark_of(format, &bytes);
    if marked.is_empty() {
        return bytes;
    }
    marked.extend_from_slice(&bytes);
    marked
}

/// What an app's area keeps before `bytes`, a value in `format`, for them to
/// say that: nothing before most of the first format.
#[must_use]
pub fn mark_of(format: Format, bytes: &[u8]) -> Vec<u8> {
    if format == Format::FIRST && bytes.first() != Some(&MARK) {
        return Vec::new();
    }
    let mut marked = vec![MARK];
    let mut left = format.get();
    for _ in 0..LONGEST {
        let part = low(left);
        left >>= 7;
        if left == 0 {
            marked.push(part);
            break;
        }
        marked.push(part.saturating_add(MORE));
    }
    marked
}

/// The format of the value that an app's area keeps as `bytes`, and the
/// value.
///
/// # Errors
///
/// [`Malformed::Mark`] when they say no format, or one that would be
/// said in fewer bytes.
pub fn unmarked(bytes: &[u8]) -> Result<(Format, &[u8]), Malformed> {
    let Some(marked) = bytes.strip_prefix(&[MARK]) else {
        return Ok((Format::FIRST, bytes));
    };
    let mut left = marked.iter();
    let mut number = 0_u32;
    for at in (0_u32..32).step_by(7) {
        let byte = left.next().ok_or(Malformed::Mark)?;
        let part = u32::from(byte & 0x7F);
        let raised = part.checked_shl(at).ok_or(Malformed::Mark)?;
        if raised >> at != part {
            return Err(Malformed::Mark);
        }
        number |= raised;
        // A last byte of no bits is one too many, or the number 0.
        match (byte & MORE, part) {
            (0, 0) => return Err(Malformed::Mark),
            (0, _) => return Ok((Format::new(number), left.as_slice())),
            _ => {}
        }
    }
    Err(Malformed::Mark)
}

/// The seven lowest bits of `number`.
const fn low(number: u32) -> u8 {
    let [lowest, ..] = number.to_le_bytes();
    lowest & 0x7F
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{marked, unmarked};
    use crate::error::Malformed;
    use crate::format::Format;

    proptest! {
        #[test]
        fn a_marked_value_says_its_format(number in 1_u32.., bytes: Vec<u8>) {
            let format = Format::new(number);
            let kept = marked(format, bytes.clone());
            prop_assert_eq!(unmarked(&kept), Ok((format, bytes.as_slice())));
        }

        #[test]
        fn what_reads_is_what_is_written(kept: Vec<u8>, is_marked: bool) {
            let kept = if is_marked { [&[0xC1], kept.as_slice()].concat() } else { kept };
            if let Ok((format, value)) = unmarked(&kept) {
                // The first format is said only where it has to be.
                let same = marked(format, value.to_vec()) == kept;
                prop_assert!(same || kept.starts_with(&[0xC1, 1]));
            }
        }
    }

    #[test]
    fn a_value_of_the_first_format_is_its_bytes() {
        assert_eq!(marked(Format::FIRST, b"ann".to_vec()), b"ann");
        assert_eq!(marked(Format::FIRST, Vec::new()), b"");
        assert_eq!(marked(Format::FIRST, vec![0xC1, 9]), [0xC1, 1, 0xC1, 9]);
        assert_eq!(marked(Format::new(2), b"ann".to_vec()), b"\xC1\x02ann");
        assert_eq!(marked(Format::new(300), Vec::new()), [0xC1, 0xAC, 2]);
        assert_eq!(
            marked(Format::new(u32::MAX), Vec::new()),
            [0xC1, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F]
        );
    }

    #[test]
    fn a_mark_that_no_one_writes_is_malformed() {
        for bytes in [
            &[0xC1][..],
            &[0xC1, 0],
            &[0xC1, 0x80],
            &[0xC1, 0x82, 0],
            &[0xC1, 0xFF, 0xFF, 0xFF, 0xFF, 0x1F],
            &[0xC1, 0x80, 0x80, 0x80, 0x80, 0x80, 1],
        ] {
            assert_eq!(unmarked(bytes), Err(Malformed::Mark), "{bytes:?}");
        }
    }
}
