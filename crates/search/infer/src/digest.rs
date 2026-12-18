//! The SHA-256 digest that names a model file.

use std::fmt;
use std::io::{self, Read};
use std::str::FromStr;

use sha2::{Digest as _, Sha256};

/// Bytes in a SHA-256 digest.
const LEN: usize = 32;

/// Bytes [`Digest::of_read`] reads at a time.
const BLOCK: usize = 1 << 20;

/// The SHA-256 digest of a model file's bytes.
///
/// Written and parsed as 64 lowercase hexadecimal digits, the form
/// `sha256sum` prints.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Digest([u8; LEN]);

impl Digest {
    /// The digest of `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    /// The digest of what `reader` reads to its end, read a block at a
    /// time: a model of gigabytes is never held whole.
    ///
    /// # Errors
    ///
    /// When reading fails.
    pub fn of_read(mut reader: impl Read) -> io::Result<Self> {
        let mut hasher = Sha256::new();
        let mut block = vec![0; BLOCK];
        loop {
            let read = match reader.read(&mut block) {
                Ok(0) => return Ok(Self(hasher.finalize().into())),
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            hasher.update(block.get(..read).unwrap_or_default());
        }
    }

    /// The digest whose bytes are `bytes`.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; LEN]) -> Self {
        Self(bytes)
    }

    /// Its bytes.
    #[must_use]
    pub const fn to_bytes(self) -> [u8; LEN] {
        self.0
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({self})")
    }
}

/// Text that is not 64 hexadecimal digits.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a SHA-256 digest is 64 hexadecimal digits")]
#[non_exhaustive]
pub struct MalformedDigest;

impl FromStr for Digest {
    type Err = MalformedDigest;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits = text.as_bytes();
        if digits.len() != LEN.saturating_mul(2) {
            return Err(MalformedDigest);
        }
        let mut bytes = [0; LEN];
        for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
            let [high, low] = pair else {
                return Err(MalformedDigest);
            };
            *byte = nibble(*high)? << 4 | nibble(*low)?;
        }
        Ok(Self(bytes))
    }
}

/// The value of one hexadecimal digit.
fn nibble(digit: u8) -> Result<u8, MalformedDigest> {
    char::from(digit)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
        .ok_or(MalformedDigest)
}

#[cfg(test)]
mod tests {
    use std::io::{self, Read};

    use super::{Digest, MalformedDigest};

    /// What a scripted reader does on a read.
    #[derive(Clone, Copy)]
    enum Step {
        Interrupted,
        Gives(&'static [u8]),
        Fails,
    }

    /// Does its steps in order, then reads the end.
    struct Scripted<I>(I);

    impl<I: Iterator<Item = Step>> Read for Scripted<I> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.next() {
                None => Ok(0),
                Some(Step::Interrupted) => Err(io::ErrorKind::Interrupted.into()),
                Some(Step::Fails) => Err(io::ErrorKind::BrokenPipe.into()),
                Some(Step::Gives(bytes)) => {
                    buf[..bytes.len()].copy_from_slice(bytes);
                    Ok(bytes.len())
                }
            }
        }
    }

    #[test]
    fn a_read_digest_goes_on_past_interruptions_and_not_past_failures() {
        let reading = |steps: &[Step]| Digest::of_read(Scripted(steps.iter().copied()));
        let interrupted = [
            Step::Interrupted,
            Step::Gives(b"wei"),
            Step::Interrupted,
            Step::Gives(b"ghts"),
        ];
        assert_eq!(reading(&interrupted).unwrap(), Digest::of(b"weights"));
        let failing = [Step::Gives(b"wei"), Step::Fails, Step::Gives(b"ghts")];
        assert_eq!(
            reading(&failing).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn the_digest_of_nothing_is_the_known_one() {
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(Digest::of(b"").to_string(), empty, "SHA-256 of no bytes");
    }

    #[test]
    fn text_round_trips() {
        let digest = Digest::of(b"oleaph");
        assert_eq!(
            digest.to_string().parse(),
            Ok(digest),
            "parse after display"
        );
        let upper = digest.to_string().to_uppercase();
        assert_eq!(upper.parse(), Ok(digest), "uppercase digits parse too");
    }

    #[test]
    fn other_text_is_refused() {
        let good = Digest::of(b"oleaph").to_string();
        let short = good.get(1..).unwrap_or_default();
        assert_eq!(short.parse::<Digest>(), Err(MalformedDigest), "63 digits");
        let long = format!("{good}0");
        assert_eq!(long.parse::<Digest>(), Err(MalformedDigest), "65 digits");
        let wrong = format!("g{short}");
        assert_eq!(wrong.parse::<Digest>(), Err(MalformedDigest), "not a digit");
        let wide = format!("é{}", good.get(2..).unwrap_or_default());
        assert_eq!(
            wide.parse::<Digest>(),
            Err(MalformedDigest),
            "a two-byte character"
        );
    }

    #[test]
    fn debug_shows_the_digits() {
        let digest = Digest::from_bytes([0xab; 32]);
        assert_eq!(
            format!("{digest:?}"),
            format!("Digest({})", "ab".repeat(32)),
            "debug form"
        );
        assert_eq!(digest.to_bytes(), [0xab; 32], "its bytes back");
    }
}
