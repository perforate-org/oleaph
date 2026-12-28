//! Which transactions a reader sees.

use std::collections::BTreeSet;
use std::str::FromStr;

/// The number of a transaction, which no other ever has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TransactionId(u64);

/// The transactions whose changes are seen by who reads now, as
/// `pg_current_snapshot()` tells: those that ended before.
///
/// A transaction is in the log a little before others see it, and long
/// before if it waits for a standby: that it was told of does not say that
/// a row read later is as it left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    /// Those from this number on had not begun.
    next: u64,
    /// These had not ended.
    running: BTreeSet<u64>,
}

impl Snapshot {
    /// Whether what `transaction` changed is seen.
    pub(crate) fn sees(&self, transaction: TransactionId) -> bool {
        transaction.0 < self.next && !self.running.contains(&transaction.0)
    }

    /// The transaction whose number ends in `low`: the one nearest to those
    /// that begin now.
    pub(crate) const fn nearest(&self, low: u32) -> TransactionId {
        let ahead = low.wrapping_sub(self.low()).cast_signed();
        TransactionId(self.next.saturating_add_signed(widened(ahead)))
    }

    /// The lower half of the next number.
    const fn low(&self) -> u32 {
        let [.., a, b, c, d] = self.next.to_be_bytes();
        u32::from_be_bytes([a, b, c, d])
    }
}

#[expect(
    clippy::as_conversions,
    reason = "`From` is not const, and nothing is lost"
)]
const fn widened(number: i32) -> i64 {
    number as i64
}

/// It is written `xmin:xmax:` and those of them that run.
impl FromStr for Snapshot {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let mut parts = text.splitn(3, ':');
        let (_oldest, next, running) = (parts.next(), parts.next(), parts.next());
        let running = running.ok_or(())?;
        let running = running.split(',').filter(|number| !number.is_empty());
        Ok(Self {
            next: next.ok_or(())?.parse().map_err(|_| ())?,
            running: running
                .map(|number| number.parse().map_err(|_| ()))
                .collect::<Result<_, _>>()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Snapshot, TransactionId};

    /// How many transactions the shorter number of the log tells apart.
    const EPOCH: u64 = 1 << 32;

    fn read(text: &str) -> Snapshot {
        text.parse().unwrap()
    }

    #[test]
    fn what_ended_before_is_seen() {
        let snapshot = read("10:20:10,14");
        for seen in [1, 9, 11, 19] {
            assert!(snapshot.sees(TransactionId(seen)), "{seen}");
        }
        for unseen in [10, 14, 20, 21] {
            assert!(!snapshot.sees(TransactionId(unseen)), "{unseen}");
        }
        assert!(!read("20:20:").sees(TransactionId(20)));
        for text in ["", "1:2", "1:x:", "1:2:x"] {
            assert!(text.parse::<Snapshot>().is_err(), "{text}");
        }
    }

    #[test]
    fn a_short_number_is_the_nearest_one() {
        let late = read(&format!("1:{}:", 3 * EPOCH + 5));
        assert_eq!(late.nearest(4), TransactionId(3 * EPOCH + 4));
        assert_eq!(late.nearest(9), TransactionId(3 * EPOCH + 9));
        assert_eq!(late.nearest(u32::MAX), TransactionId(3 * EPOCH - 1));
        let end = read(&format!("1:{}:", 2 * EPOCH - 1));
        assert_eq!(end.nearest(3), TransactionId(2 * EPOCH + 3));
    }
}
