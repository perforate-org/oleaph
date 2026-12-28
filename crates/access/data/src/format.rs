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

use std::fmt;

use crate::error::Malformed;

/// What a value that says its format begins with.
const MARK: u8 = 0xC1;

/// The number of a format: that of the change which made it, and 1 for the
/// format from before every change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Format(u32);

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Format {
    /// The format of data that no change made.
    pub const FIRST: Self = Self(1);

    /// The format that the change `number` made.
    #[must_use]
    pub const fn new(number: u32) -> Self {
        Self(number)
    }

    /// Its number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// `bytes`, a value in this format, as an app's area keeps them.
    #[must_use]
    pub fn mark(self, bytes: Vec<u8>) -> Vec<u8> {
        if self == Self::FIRST && bytes.first() != Some(&MARK) {
            return bytes;
        }
        let mut marked = vec![MARK];
        let mut left = self.0;
        while let Some(rest) = left.checked_shr(7).filter(|rest| *rest > 0) {
            marked.push(low(left) | 0x80);
            left = rest;
        }
        marked.push(low(left));
        marked.extend_from_slice(&bytes);
        marked
    }

    /// The format of the value that an app's area keeps as `bytes`, and the
    /// value.
    ///
    /// # Errors
    ///
    /// [`Malformed::Mark`] when they say no format, or one that would be
    /// said in fewer bytes.
    pub fn split(bytes: &[u8]) -> Result<(Self, &[u8]), Malformed> {
        let Some(marked) = bytes.strip_prefix(&[MARK]) else {
            return Ok((Self::FIRST, bytes));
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
            match (byte & 0x80, part) {
                (0, 0) => return Err(Malformed::Mark),
                (0, _) => return Ok((Self(number), left.as_slice())),
                _ => {}
            }
        }
        Err(Malformed::Mark)
    }
}

/// The seven lowest bits of `number`.
const fn low(number: u32) -> u8 {
    let [lowest, ..] = number.to_le_bytes();
    lowest & 0x7F
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::Format;
    use crate::error::Malformed;

    proptest! {
        #[test]
        fn a_marked_value_says_its_format(number in 1_u32.., bytes: Vec<u8>) {
            let format = Format::new(number);
            let kept = format.mark(bytes.clone());
            prop_assert_eq!(Format::split(&kept), Ok((format, bytes.as_slice())));
        }

        #[test]
        fn what_reads_is_what_is_written(kept: Vec<u8>, marked: bool) {
            let kept = if marked { [&[0xC1], kept.as_slice()].concat() } else { kept };
            if let Ok((format, value)) = Format::split(&kept) {
                // The first format is said only where it has to be.
                let same = format.mark(value.to_vec()) == kept;
                prop_assert!(same || kept.starts_with(&[0xC1, 1]));
            }
        }
    }

    #[test]
    fn a_value_of_the_first_format_is_its_bytes() {
        assert_eq!(Format::FIRST.mark(b"ann".to_vec()), b"ann");
        assert_eq!(Format::FIRST.mark(Vec::new()), b"");
        assert_eq!(Format::FIRST.mark(vec![0xC1, 9]), [0xC1, 1, 0xC1, 9]);
        assert_eq!(Format::new(2).mark(b"ann".to_vec()), b"\xC1\x02ann");
        assert_eq!(Format::new(300).mark(Vec::new()), [0xC1, 0xAC, 2]);
        assert_eq!(
            Format::new(u32::MAX).mark(Vec::new()),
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
            assert_eq!(Format::split(bytes), Err(Malformed::Mark), "{bytes:?}");
        }
        assert_eq!(
            (Format::new(7).to_string(), Format::new(7).get()),
            ("7".to_owned(), 7)
        );
    }
}
