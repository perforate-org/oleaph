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
        Self::with(
            body,
            &BrotliEncoderParams {
                quality: QUALITY,
                ..BrotliEncoderParams::default()
            },
        )
    }

    /// `body` in Brotli, as small as it gets, for what is packed once and
    /// read many times; `None` where [`Packed::of`] is.
    ///
    /// It takes about a second for each MB, and what does not shrink is told
    /// as soon as by [`Packed::of`].
    #[must_use]
    pub fn best(body: &[u8]) -> Option<Self> {
        let _shrinks = Self::of(body)?;
        // By default it tries as hard as it can, some fifty times the work.
        Self::with(body, &BrotliEncoderParams::default())
    }

    fn with(body: &[u8], parameters: &BrotliEncoderParams) -> Option<Self> {
        let mut coded = Vec::new();
        let _length = brotli::BrotliCompress(&mut &*body, &mut coded, parameters).ok()?;
        coded.shrink_to_fit();
        crate::is_worth(&coded, body).then(|| Self {
            coded: coded.into(),
            whole: body.len(),
        })
    }

    /// What was kept elsewhere of a body: `coded` in Brotli, and `whole`
    /// bytes long before.
    #[must_use]
    pub const fn again(coded: Bytes, whole: usize) -> Self {
        Self { coded, whole }
    }

    /// How long the body was.
    #[must_use]
    pub const fn whole_len(&self) -> usize {
        self.whole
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

/// Whether `coded` is `whole` in Brotli. It reads no more of `coded` than
/// makes that, whatever else it would make.
#[must_use]
pub fn is_packed(coded: &[u8], whole: &[u8]) -> bool {
    let mut left = Left(whole);
    brotli::BrotliDecompress(&mut &*coded, &mut left).is_ok() && left.0.is_empty()
}

/// What is still to be written of a body: it takes nothing else.
struct Left<'body>(&'body [u8]);

impl io::Write for Left<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let left = self.0.strip_prefix(buf);
        self.0 = left.ok_or(io::ErrorKind::InvalidData)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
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

    use super::{Packed, is_packed};

    #[test]
    fn what_does_not_shrink_is_left() {
        assert_eq!(Packed::of(b""), None);
        assert_eq!(Packed::of(b"abc"), None);
        let page = "<li>lamp</li>".repeat(100);
        let packed = Packed::of(page.as_bytes()).unwrap();
        assert!((1..100).contains(&packed.coded().len()));
        let shown = format!("Packed {{ coded: {}, whole: 1300 }}", packed.coded().len());
        assert_eq!(format!("{packed:?}"), shown);
        assert_eq!(packed.whole_len(), 1300);
        assert_eq!(packed.whole().unwrap(), page.as_bytes());
        assert_eq!(Packed::again(packed.coded(), 1300), packed);
    }

    #[test]
    fn what_shrinks_too_little_is_left() {
        // Of a hundred letters by chance, which take some 6.7 bits each.
        let mut state = 1_u32;
        let mut letter = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            u8::try_from((state >> 16) % 100).unwrap() + 32
        };
        let body: Vec<u8> = std::iter::repeat_with(&mut letter).take(3000).collect();
        let mut packed = 0;
        for whole in 1..body.len() {
            if let Some(kept) = Packed::of(&body[..whole]) {
                packed += 1;
                let saved = whole - kept.coded().len();
                assert!(saved > whole.div_ceil(8), "{saved} of {whole}");
            }
        }
        assert!((1..2999).contains(&packed), "{packed}");
    }

    #[test]
    fn a_body_is_packed_as_hard_as_is_worth_it() {
        let items = (0..500).map(|item| format!("<li>lamp {item} at {}</li>", item * 7 % 31));
        let packed = Packed::of(items.collect::<String>().as_bytes()).unwrap();
        // Fewer would have taken far longer, and are not worth it.
        assert_eq!(packed.coded().len(), 1108);
    }

    #[test]
    fn what_is_read_often_is_packed_harder() {
        let items = (0..500).map(|item| format!("<li>lamp {item} at {}</li>", item * 7 % 31));
        let body = items.collect::<String>().into_bytes();
        let best = Packed::best(&body).unwrap();
        assert!(best.coded().len() < Packed::of(&body).unwrap().coded().len());
        assert_eq!(best.whole().unwrap(), body);
        assert_eq!(Packed::best(b"abc"), None);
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

    #[test]
    fn it_is_told_whether_one_is_the_other() {
        let page = "<li>lamp</li>".repeat(9000);
        let coded = Packed::of(page.as_bytes()).unwrap().coded();
        assert!(is_packed(&coded, page.as_bytes()));
        assert!(!is_packed(&coded, page.replacen('l', "L", 1).as_bytes()));
        assert!(!is_packed(&coded, &page.as_bytes()[1..]));
        assert!(!is_packed(&coded, &page.as_bytes()[..page.len() - 1]));
        assert!(!is_packed(&coded, (page.clone() + "<").as_bytes()));
        assert!(!is_packed(&coded[..coded.len() - 1], page.as_bytes()));
        assert!(!is_packed(b"no Brotli", b"no Brotli"));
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
