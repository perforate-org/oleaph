//! What a space lets an app spend: the bytes its area may store and the fuel
//! its calls may burn in a day, and what curbs one that spent more. And how it
//! is asked: what nobody may ask it for a while, and how many nodes answer.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};

mod pauses;
mod reads;

pub use pauses::{BadPauses, Pause, Pauses, Pausing};
pub(crate) use reads::Readings;
pub use reads::{BadReads, Reads};

/// What a space lets an app spend, on all its shards together: the
/// bytes its area may store, and the fuel its calls may burn in a day,
/// each unlimited unless set.
///
/// Written `stores <bytes> burns <fuel>`, either `none` for no limit.
/// The shards take no notice of it: the meta shard judges by it what the
/// shards' leaders report, and installs a [`Curb`] on the app's shards
/// when the app spends more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Limits {
    stored: Option<u64>,
    burned: Option<u64>,
}

/// Text that is not [`Limits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("limits are `stores <bytes> burns <fuel>`, either `none`")]
pub struct BadLimits;

impl Limits {
    /// No limits: the default.
    pub const NONE: Self = Self {
        stored: None,
        burned: None,
    };

    /// What curbs an app that stores `stored` bytes, and burned `burned`
    /// fuel today: the fuel first, which stops every call.
    #[must_use]
    pub fn curb(self, stored: u64, burned: u64) -> Curb {
        if self.burned.is_some_and(|most| burned > most) {
            Curb::Exhausted
        } else if self.stored.is_some_and(|most| stored > most) {
            Curb::Full
        } else {
            Curb::Free
        }
    }

    /// Appends `stored u64 | burned u64`, `u64::MAX` for no limit.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        for limit in [self.stored, self.burned] {
            out.extend_from_slice(&limit.unwrap_or(u64::MAX).to_le_bytes());
        }
    }

    /// Reads what [`Limits::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let limit = |most: u64| (most != u64::MAX).then_some(most);
        Ok(Self {
            stored: limit(reader.read()?),
            burned: limit(reader.read()?),
        })
    }
}

/// A limit's text: a whole number below `u64::MAX`, or `none`.
fn limit(text: &str) -> Result<Option<u64>, BadLimits> {
    match text {
        "none" => Ok(None),
        number => match number.parse::<u64>() {
            Ok(u64::MAX) | Err(_) => Err(BadLimits),
            Ok(most) => Ok(Some(most)),
        },
    }
}

impl FromStr for Limits {
    type Err = BadLimits;

    fn from_str(text: &str) -> Result<Self, BadLimits> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let ["stores", stored, "burns", burned] = words.as_slice() else {
            return Err(BadLimits);
        };
        Ok(Self {
            stored: limit(stored)?,
            burned: limit(burned)?,
        })
    }
}

/// `stores <bytes> burns <fuel>`, either `none`.
impl fmt::Display for Limits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown = |limit: Option<u64>| limit.map_or_else(|| "none".to_owned(), |n| n.to_string());
        write!(
            f,
            "stores {} burns {}",
            shown(self.stored),
            shown(self.burned)
        )
    }
}

/// What curbs an app that spent more than the limits its space sets
/// it, as the meta shard last judged from what the shards' leaders
/// reported.
///
/// Installing it is one command in the log, so every replica of a shard
/// refuses the app's calls from the same place on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Curb {
    /// Nothing: it keeps within them, the default.
    #[default]
    Free,
    /// Its area stores more than its space lets it: a call of it that
    /// writes is refused with [`Abort::Full`], one that only reads runs.
    ///
    /// [`Abort::Full`]: crate::Abort::Full
    Full,
    /// It burned the fuel its space gives it for the period: a call of
    /// it is refused with [`Abort::Exhausted`] until the next.
    ///
    /// [`Abort::Exhausted`]: crate::Abort::Exhausted
    Exhausted,
}

/// Text that names no [`Curb`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("the curb is `free`, `full` or `exhausted`")]
pub struct BadCurb;

impl FromStr for Curb {
    type Err = BadCurb;

    fn from_str(name: &str) -> Result<Self, BadCurb> {
        match name {
            "free" => Ok(Self::Free),
            "full" => Ok(Self::Full),
            "exhausted" => Ok(Self::Exhausted),
            _ => Err(BadCurb),
        }
    }
}

/// `free`, `full` or `exhausted`.
impl fmt::Display for Curb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Free => "free",
            Self::Full => "full",
            Self::Exhausted => "exhausted",
        })
    }
}

/// The tag of [`Curb::Free`].
const FREE: u8 = 0;
/// The tag of [`Curb::Full`].
const FULL: u8 = 1;
/// The tag of [`Curb::Exhausted`].
const EXHAUSTED: u8 = 2;

impl Curb {
    /// Appends its tag.
    pub(in crate::command::install) fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Free => FREE,
            Self::Full => FULL,
            Self::Exhausted => EXHAUSTED,
        });
    }

    /// Reads what [`Curb::encode`] wrote off the front of `reader`.
    pub(in crate::command::install) fn decode(
        reader: &mut Reader<'_>,
    ) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            FREE => Ok(Self::Free),
            FULL => Ok(Self::Full),
            EXHAUSTED => Ok(Self::Exhausted),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::{BadLimits, Curb, Limits};

    #[test]
    fn limits_read_as_they_show_and_curb_what_spends_more() {
        let limits: Limits = "stores 100 burns 5".parse().unwrap();
        assert_eq!(limits.to_string(), "stores 100 burns 5");
        assert_eq!(limits.curb(100, 5), Curb::Free, "at the limits");
        assert_eq!(limits.curb(101, 5), Curb::Full);
        assert_eq!(limits.curb(101, 6), Curb::Exhausted, "fuel first");
        assert_eq!(limits.curb(0, 6), Curb::Exhausted);
        let unlimited: Limits = "stores none burns none".parse().unwrap();
        assert_eq!(unlimited, Limits::NONE);
        assert_eq!(unlimited.curb(u64::MAX, u64::MAX), Curb::Free);
        assert_eq!(unlimited.to_string(), "stores none burns none");
        for bad in [
            "",
            "stores 1",
            "burns 1 stores 1",
            "stores -1 burns 1",
            "stores 18446744073709551615 burns 1",
            "stores 1 burns 1 more",
        ] {
            assert_eq!(bad.parse::<Limits>(), Err(BadLimits), "{bad:?}");
        }
        for each in [limits, unlimited, "stores none burns 7".parse().unwrap()] {
            let mut out = Vec::new();
            each.encode(&mut out);
            assert_eq!(out.len(), 16);
            assert_eq!(Limits::decode(&mut Reader::new(&out)), Ok(each));
        }
    }
}
