//! How many of the people get a version.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

/// How many hundredths of a percent are one.
const PERCENT: u16 = 100;

/// How many numbers there are: one for each hundredth of a percent.
const NUMBERS: u16 = 100 * PERCENT;

/// How many of the people get a version, in hundredths of a percent.
///
/// Its text form is a percentage: `5%`, `12.5%`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Share(u16);

/// The text names no share of the people.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a share of the people: 0% to 100%, with two decimals at most, as `5%` or `12.5%`")]
#[non_exhaustive]
pub struct BadShare;

impl Share {
    /// Nobody.
    pub const NOBODY: Self = Self(0);

    /// Everybody.
    pub const EVERYBODY: Self = Self(NUMBERS);

    /// The share of `hundredths` of a percent, if there are no more than
    /// that.
    const fn new(hundredths: u16) -> Option<Self> {
        if hundredths > NUMBERS {
            return None;
        }
        Some(Self(hundredths))
    }

    /// How many hundredths of a percent it is.
    #[must_use]
    pub const fn hundredths(self) -> u16 {
        self.0
    }

    /// Appends its hundredths of a percent.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.0.to_le_bytes());
    }

    /// Reads what [`Share::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or is more than everybody.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Self::new(reader.read()?).ok_or(DecodeError::Invalid)
    }
}

impl fmt::Display for Share {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // At least the one digit before the point.
        let digits = format!("{:03}", self.0);
        let (whole, rest) = digits.split_at(digits.len().saturating_sub(2));
        match rest.trim_end_matches('0') {
            "" => write!(f, "{whole}%"),
            rest => write!(f, "{whole}.{rest}%"),
        }
    }
}

impl FromStr for Share {
    type Err = BadShare;

    fn from_str(text: &str) -> Result<Self, BadShare> {
        let number = text.strip_suffix('%').ok_or(BadShare)?;
        let (whole, rest) = number.split_once('.').unwrap_or((number, "0"));
        let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
        if !digits(whole) || !digits(rest) || rest.is_empty() || rest.len() > 2 {
            return Err(BadShare);
        }
        // `5` after the point is fifty hundredths.
        let rest: u16 = format!("{rest:0<2}").parse().map_err(|_| BadShare)?;
        whole
            .parse::<u16>()
            .ok()
            .and_then(|whole| whole.checked_mul(PERCENT)?.checked_add(rest))
            .and_then(Self::new)
            .ok_or(BadShare)
    }
}

#[cfg(test)]
mod tests {
    use super::{BadShare, NUMBERS, Share};

    #[test]
    fn a_share_is_written_as_a_percentage() {
        for (text, hundredths) in [
            ("0%", 0),
            ("0.01%", 1),
            ("5%", 500),
            ("12.5%", 1_250),
            ("33.33%", 3_333),
            ("7.05%", 705),
            ("100%", NUMBERS),
        ] {
            assert_eq!(text.parse(), Ok(Share(hundredths)));
            assert_eq!(Share(hundredths).to_string(), text);
        }
        assert_eq!("12.50%".parse(), Ok(Share(1_250)));
        assert_eq!("0%".parse(), Ok(Share::NOBODY));
        assert_eq!("100%".parse(), Ok(Share::EVERYBODY));
        for bad in [
            "", "%", "5", "5 %", "-5%", "+5%", "5.%", "5.125%", "5.+1%", ".5%", "100.01%", "101%",
            "655%", "65536%", "5%%",
        ] {
            assert_eq!(bad.parse::<Share>(), Err(BadShare), "{bad}");
        }
    }
}
