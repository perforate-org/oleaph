//! How large a space lets the body of an app be: its bytes, and the
//! code, functions and globals of each module it holds.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

/// How large a space lets the body of an app be, read before the app
/// is installed.
///
/// Written `body <bytes> code <bytes> functions <n> globals <n>`. The
/// default is the Internet Computer's for a canister's module, but for
/// the body, which also holds a web app's files, an engine it carries
/// taking 18 MiB of it, and for the code, of which an app in Go has 12 MiB
/// with the standard library alone and 27 MiB with gin: 64 MiB of body, and
/// per module 32 MiB of code, 50 000 functions and 1 000 globals. None may go
/// past [`Sizes::MOST`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sizes {
    body: u64,
    code: u64,
    functions: u64,
    globals: u64,
}

/// A size a body may be bounded in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Measure {
    /// The bytes of the whole body.
    Body(u64),
    /// The bytes of the code of one module.
    Code(u64),
    /// The functions one module declares, besides those it imports.
    Functions(u64),
    /// The globals one module declares, besides those it imports.
    Globals(u64),
}

/// A body measures more than its bounds let it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Exceeds {
    measured: Measure,
    most: u64,
}

/// Text that is not [`Sizes`], or bounds past [`Sizes::MOST`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "sizes are `body <bytes> code <bytes> functions <n> globals <n>`, at most `{}`",
    Sizes::MOST
)]
pub struct BadSizes;

impl Sizes {
    /// The bounds of a space that sets none.
    pub const DEFAULT: Self = Self {
        body: 64 << 20,
        code: 32 << 20,
        functions: 50_000,
        globals: 1_000,
    };

    /// The most any space may let a body be: the Internet Computer's
    /// largest module, and twenty times its functions and globals.
    pub const MOST: Self = Self {
        body: 100 << 20,
        code: 100 << 20,
        functions: 1_000_000,
        globals: 20_000,
    };

    /// Whether `measured` is within these bounds.
    ///
    /// # Errors
    ///
    /// When it is more than they let it be.
    pub const fn admit(&self, measured: Measure) -> Result<(), Exceeds> {
        let (size, most) = match measured {
            Measure::Body(size) => (size, self.body),
            Measure::Code(size) => (size, self.code),
            Measure::Functions(count) => (count, self.functions),
            Measure::Globals(count) => (count, self.globals),
        };
        if size > most {
            Err(Exceeds { measured, most })
        } else {
            Ok(())
        }
    }

    /// The four bounds, in the order they are written.
    const fn each(self) -> [u64; 4] {
        [self.body, self.code, self.functions, self.globals]
    }

    /// The bounds `each` holds, if none is past [`Sizes::MOST`].
    fn of(each: [u64; 4]) -> Option<Self> {
        let within = each
            .iter()
            .zip(Self::MOST.each())
            .all(|(bound, most)| *bound <= most);
        let [body, code, functions, globals] = each;
        within.then_some(Self {
            body,
            code,
            functions,
            globals,
        })
    }

    /// Appends `body u64 | code u64 | functions u64 | globals u64`.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        for bound in self.each() {
            out.extend_from_slice(&bound.to_le_bytes());
        }
    }

    /// Reads what [`Sizes::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let each = [
            reader.read()?,
            reader.read()?,
            reader.read()?,
            reader.read()?,
        ];
        Self::of(each).ok_or(DecodeError::Invalid)
    }
}

impl Default for Sizes {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl FromStr for Sizes {
    type Err = BadSizes;

    fn from_str(text: &str) -> Result<Self, BadSizes> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let [
            "body",
            body,
            "code",
            code,
            "functions",
            functions,
            "globals",
            globals,
        ] = words.as_slice()
        else {
            return Err(BadSizes);
        };
        let bound = |word: &&str| word.parse::<u64>().map_err(|_| BadSizes);
        let each = [
            bound(body)?,
            bound(code)?,
            bound(functions)?,
            bound(globals)?,
        ];
        Self::of(each).ok_or(BadSizes)
    }
}

/// `body <bytes> code <bytes> functions <n> globals <n>`.
impl fmt::Display for Sizes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "body {} code {} functions {} globals {}",
            self.body, self.code, self.functions, self.globals
        )
    }
}

/// What was measured, and the most it may be.
impl fmt::Display for Exceeds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let most = self.most;
        match self.measured {
            Measure::Body(size) => write!(f, "the body holds {size} bytes, more than {most}"),
            Measure::Code(size) => {
                write!(f, "a module holds {size} bytes of code, more than {most}")
            }
            Measure::Functions(count) => {
                write!(f, "a module declares {count} functions, more than {most}")
            }
            Measure::Globals(count) => {
                write!(f, "a module declares {count} globals, more than {most}")
            }
        }
    }
}

impl std::error::Error for Exceeds {}

impl Exceeds {
    /// Appends `measure u8 | size u64 | most u64`: the measure `0` body,
    /// `1` code, `2` functions or `3` globals.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        let (tag, size) = match self.measured {
            Measure::Body(size) => (0_u8, size),
            Measure::Code(size) => (1, size),
            Measure::Functions(count) => (2, count),
            Measure::Globals(count) => (3, count),
        };
        out.push(tag);
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&self.most.to_le_bytes());
    }

    /// Reads what [`Exceeds::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read::<u8>()?;
        let size = reader.read()?;
        let measured = match tag {
            0 => Measure::Body(size),
            1 => Measure::Code(size),
            2 => Measure::Functions(size),
            3 => Measure::Globals(size),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self {
            measured,
            most: reader.read()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::{BadSizes, Exceeds, Measure, Sizes};

    #[test]
    fn bounds_read_as_they_show_and_admit_up_to_each() {
        let text = "body 67108864 code 33554432 functions 50000 globals 1000";
        assert_eq!(text.parse(), Ok(Sizes::DEFAULT));
        assert_eq!(Sizes::DEFAULT.to_string(), text);
        assert_eq!(Sizes::default(), Sizes::DEFAULT);
        let most = Sizes::MOST.to_string();
        assert_eq!(
            most,
            "body 104857600 code 104857600 functions 1000000 globals 20000"
        );
        assert_eq!(most.parse(), Ok(Sizes::MOST));
        let small: Sizes = "body 10 code 20 functions 30 globals 40".parse().unwrap();
        for (at, past) in [
            (Measure::Body(10), Measure::Body(11)),
            (Measure::Code(20), Measure::Code(21)),
            (Measure::Functions(30), Measure::Functions(31)),
            (Measure::Globals(40), Measure::Globals(41)),
        ] {
            assert_eq!(small.admit(at), Ok(()), "{at:?}");
            assert!(small.admit(past).is_err(), "{past:?}");
        }
        assert_eq!(
            small.admit(Measure::Body(11)).unwrap_err().to_string(),
            "the body holds 11 bytes, more than 10"
        );
        assert_eq!(
            small.admit(Measure::Code(21)).unwrap_err().to_string(),
            "a module holds 21 bytes of code, more than 20"
        );
        assert_eq!(
            small.admit(Measure::Functions(31)).unwrap_err().to_string(),
            "a module declares 31 functions, more than 30"
        );
        assert_eq!(
            small.admit(Measure::Globals(41)).unwrap_err().to_string(),
            "a module declares 41 globals, more than 40"
        );
    }

    #[test]
    fn bounds_past_the_most_or_of_other_words_are_refused() {
        for bad in [
            "",
            "body 1 code 1 functions 1",
            "code 1 body 1 functions 1 globals 1",
            "body -1 code 1 functions 1 globals 1",
            "body 104857601 code 1 functions 1 globals 1",
            "body 1 code 104857601 functions 1 globals 1",
            "body 1 code 1 functions 1000001 globals 1",
            "body 1 code 1 functions 1 globals 20001",
            "body 1 code 1 functions 1 globals 1 more",
        ] {
            assert_eq!(bad.parse::<Sizes>(), Err(BadSizes), "{bad:?}");
        }
    }

    #[test]
    fn bounds_round_trip_and_past_the_most_do_not_decode() {
        for bounds in [Sizes::DEFAULT, Sizes::MOST] {
            let mut out = Vec::new();
            bounds.encode(&mut out);
            assert_eq!(out.len(), 32);
            assert_eq!(Sizes::decode(&mut Reader::new(&out)), Ok(bounds));
        }
        let mut past = Vec::new();
        for bound in [100 << 20, 100 << 20, 1_000_000, 20_001_u64] {
            past.extend_from_slice(&bound.to_le_bytes());
        }
        assert!(Sizes::decode(&mut Reader::new(&past)).is_err());
    }

    #[test]
    fn what_exceeds_round_trips() {
        let small: Sizes = "body 1 code 2 functions 3 globals 4".parse().unwrap();
        for measured in [
            Measure::Body(5),
            Measure::Code(6),
            Measure::Functions(7),
            Measure::Globals(8),
        ] {
            let exceeds = small.admit(measured).unwrap_err();
            let mut out = Vec::new();
            exceeds.encode(&mut out);
            assert_eq!(out.len(), 17);
            assert_eq!(Exceeds::decode(&mut Reader::new(&out)), Ok(exceeds));
        }
        assert_eq!(
            Exceeds::decode(&mut Reader::new(&[4; 17])),
            Err(oleaph_codec::DecodeError::Tag(4))
        );
    }
}
