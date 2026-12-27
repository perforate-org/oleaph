//! A body kept in Brotli.

use std::fmt;
use std::io;

use brotli::enc::BrotliEncoderParams;
use bytes::Bytes;

/// How hard to try. On pages of some 45 KB, 4 leaves 27% of them, 5 leaves
/// 25.6% in a quarter more time, and 9 leaves 25.4% in nine times that of 5.
const QUALITY: i32 = 5;

/// A body in Brotli that takes less than it did, and how long it was.
#[derive(Clone, PartialEq, Eq)]
pub struct Packed {
    coded: Bytes,
    whole: usize,
}

impl Packed {
    /// `body` in Brotli; `None` when that would save less than an eighth of
    /// it, and so is not worth the work of reading it.
    ///
    /// It takes about a millisecond for each 30 KB.
    #[must_use]
    pub fn of(body: &[u8]) -> Option<Self> {
        let parameters = BrotliEncoderParams {
            quality: QUALITY,
            size_hint: body.len(),
            ..BrotliEncoderParams::default()
        };
        let mut coded = Vec::new();
        let _length = brotli::BrotliCompress(&mut &*body, &mut coded, &parameters).ok()?;
        let most = body.len().saturating_sub(body.len().div_ceil(8));
        coded.shrink_to_fit();
        (coded.len() < most).then(|| Self {
            coded: coded.into(),
            whole: body.len(),
        })
    }

    /// The body in Brotli.
    #[must_use]
    pub fn coded(&self) -> Bytes {
        self.coded.clone()
    }

    /// The body as it was.
    ///
    /// # Errors
    ///
    /// When what is kept is not Brotli of a body as long as it was: never,
    /// unless it was damaged.
    pub fn whole(&self) -> io::Result<Vec<u8>> {
        let mut whole = Vec::with_capacity(self.whole);
        brotli::BrotliDecompress(&mut &*self.coded, &mut whole)?;
        if whole.len() == self.whole {
            Ok(whole)
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    }
}

impl fmt::Debug for Packed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Packed")
            .field("coded", &self.coded.len())
            .field("whole", &self.whole)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::Packed;

    #[test]
    fn what_does_not_shrink_is_left() {
        assert_eq!(Packed::of(b""), None);
        assert_eq!(Packed::of(b"abc"), None);
        let page = "<li>lamp</li>".repeat(100);
        let packed = Packed::of(page.as_bytes()).unwrap();
        assert!(packed.coded().len() < 100);
        assert_eq!(packed.whole().unwrap(), page.as_bytes());
    }

    #[test]
    fn what_is_damaged_is_told() {
        let page = "<li>lamp</li>".repeat(100);
        let packed = Packed::of(page.as_bytes()).unwrap();
        let mut short = packed.clone();
        short.coded.truncate(short.coded.len() - 1);
        assert!(short.whole().is_err());
        let mut other = packed;
        other.whole = 1;
        assert!(other.whole().is_err());
    }

    proptest! {
        #[test]
        fn a_body_comes_back(body in "[a-d<>/ ]{0,2000}") {
            if let Some(packed) = Packed::of(body.as_bytes()) {
                prop_assert!(packed.coded().len() < body.len());
                prop_assert_eq!(packed.whole().unwrap(), body.into_bytes());
            }
        }
    }
}
