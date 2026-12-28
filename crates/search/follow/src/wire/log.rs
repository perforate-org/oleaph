//! The log of a database as it sends it.

use std::fmt;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::{Buf as _, BufMut as _, Bytes, BytesMut};
use serde::{Deserialize, Serialize};

/// Where in the log of a database something is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub(crate) struct Lsn(u64);

impl Lsn {
    pub(crate) const fn new(at: u64) -> Self {
        Self(at)
    }

    /// How many bytes of the log lie between it and an earlier place.
    pub(crate) const fn since(self, earlier: Self) -> u64 {
        self.0.saturating_sub(earlier.0)
    }
}

impl FromStr for Lsn {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let (high, low) = text.split_once('/').ok_or(())?;
        let half = |digits| u32::from_str_radix(digits, 16).map_err(|_| ());
        Ok(Self(u64::from(half(high)?) << 32 | u64::from(half(low)?)))
    }
}

impl fmt::Display for Lsn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:X}/{:X}", self.0 >> 32, self.0 & 0xffff_ffff)
    }
}

/// One thing that a database sends as its log goes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Sent {
    /// A message of its output plugin.
    Change(Bytes),
    /// How far it has sent all there is.
    Reached(Lsn),
}

impl Sent {
    /// What `data` holds, if it is anything known.
    pub(crate) fn read(mut data: Bytes) -> Option<Self> {
        match data.try_get_u8().ok()? {
            b'w' => {
                // Where it starts, where the log ends, and when it was sent.
                let _head = data.split_to_checked(24)?;
                Some(Self::Change(data))
            }
            b'k' => Some(Self::Reached(Lsn(data.try_get_u64().ok()?))),
            _ => None,
        }
    }
}

/// Splits off what may be shorter.
trait SplitChecked: Sized {
    fn split_to_checked(&mut self, len: usize) -> Option<Self>;
}

impl SplitChecked for Bytes {
    fn split_to_checked(&mut self, len: usize) -> Option<Self> {
        (self.len() >= len).then(|| self.split_to(len))
    }
}

/// Seconds from 1970 to 2000, when `PostgreSQL`'s time starts.
const EPOCH: u64 = 946_684_800;

/// What tells a database that nothing before `done` is needed again.
pub(crate) fn acknowledgement(done: Lsn, now: SystemTime) -> BytesMut {
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let now = now.saturating_sub(std::time::Duration::from_secs(EPOCH));
    let mut told = BytesMut::with_capacity(34);
    told.put_u8(b'r');
    // Written, flushed and applied.
    for _ in 0..3 {
        told.put_u64(done.0);
    }
    told.put_u64(u64::try_from(now.as_micros()).unwrap_or(u64::MAX));
    // It need not answer.
    told.put_u8(0);
    told
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use bytes::Bytes;

    use super::{EPOCH, Lsn, Sent, acknowledgement};

    #[test]
    fn a_place_reads_as_it_is_written() {
        let place: Lsn = "16/B374D848".parse().unwrap();
        assert_eq!(place, Lsn(0x16_b374_d848));
        assert_eq!(place.to_string(), "16/B374D848");
        for text in ["", "16", "x/1", "1/x", "1/100000000"] {
            assert!(text.parse::<Lsn>().is_err(), "{text}");
        }
        assert_eq!(place.since(Lsn(0x16_b374_d800)), 0x48);
        assert_eq!(Lsn::new(1).since(place), 0);
    }

    #[test]
    fn what_is_sent_is_told_apart() {
        let mut change = vec![b'w'];
        change.extend([7; 24]);
        assert_eq!(
            Sent::read(change.clone().into()),
            Some(Sent::Change(Bytes::new()))
        );
        change.extend(b"B");
        assert_eq!(
            Sent::read(change.into()),
            Some(Sent::Change(Bytes::from_static(b"B")))
        );
        assert_eq!(Sent::read(Bytes::from_static(b"w123")), None);
        let mut reached = vec![b'k'];
        reached.extend(9_u64.to_be_bytes());
        reached.extend([0; 9]);
        assert_eq!(Sent::read(reached.into()), Some(Sent::Reached(Lsn(9))));
        assert_eq!(Sent::read(Bytes::from_static(b"k123")), None);
        assert_eq!(Sent::read(Bytes::from_static(b"?")), None);
        assert_eq!(Sent::read(Bytes::new()), None);
    }

    #[test]
    fn an_acknowledgement_is_laid_out_as_postgresql_has_it() {
        let now = UNIX_EPOCH + Duration::from_secs(EPOCH) + Duration::from_micros(5);
        let told = acknowledgement(Lsn(3), now);
        let mut expected = vec![b'r'];
        for number in [3_u64, 3, 3, 5] {
            expected.extend(number.to_be_bytes());
        }
        expected.push(0);
        assert_eq!(told.as_ref(), expected);
    }
}
