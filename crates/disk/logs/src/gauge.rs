//! How much of what an app logs is kept when it logs more than it may.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::RequestId;

/// How much an app logs on this node.
///
/// Of one that logs more than it may, whole requests are kept, and by their
/// numbers: every node that worked on a request keeps it, or none does, as
/// long as each has as much to do.
#[derive(Debug)]
pub(crate) struct Gauge {
    /// The most bytes it may log in a second.
    most: u64,
    /// What the apps of an area count together.
    meter: Arc<Mutex<Meter>>,
    dropped: AtomicU64,
}

#[derive(Debug)]
struct Meter {
    second: u64,
    /// The bytes it logged in this second, or would have.
    offered: u64,
    /// The numbers up to this one are kept in this second.
    share: u64,
}

impl Gauge {
    pub(crate) fn new(most: u64) -> Self {
        let meter = Meter {
            second: 0,
            offered: 0,
            share: u64::MAX,
        };
        Self {
            most,
            meter: Arc::new(Mutex::new(meter)),
            dropped: AtomicU64::new(0),
        }
    }

    /// That of another app, which may log only as much as both together may.
    pub(crate) fn beside(&self) -> Self {
        Self {
            most: self.most,
            meter: Arc::clone(&self.meter),
            dropped: AtomicU64::new(0),
        }
    }

    /// Whether the `size` bytes that a call for `request` logs in the second
    /// `second` are to be kept: as many of all as were within the bounds in
    /// the second before. Counts them as dropped if not.
    pub(crate) fn admits(&self, request: RequestId, size: u64, second: u64) -> bool {
        let mut meter = self.meter.lock();
        if second != meter.second {
            let is_next = second == meter.second.saturating_add(1);
            let offered = if is_next { meter.offered } else { 0 };
            meter.share = if offered <= self.most {
                u64::MAX
            } else {
                let part = u64::MAX.checked_div(offered).unwrap_or(u64::MAX);
                part.saturating_mul(self.most)
            };
            meter.second = second;
            meter.offered = 0;
        }
        meter.offered = meter.offered.saturating_add(size);
        let admitted = request.spread() <= meter.share;
        drop(meter);
        if !admitted {
            self.drop_one();
        }
        admitted
    }

    /// Counts a call that was not kept for another reason.
    pub(crate) fn drop_one(&self) {
        let _before = self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// How many calls were not kept since this was last asked.
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.swap(0, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::Gauge;
    use crate::RequestId;

    /// Numbers that are spread evenly.
    fn requests() -> impl Iterator<Item = RequestId> {
        (0..=u8::MAX).map(|at| {
            let mut bytes = [0; 16];
            bytes[8] = at >> 2;
            bytes[9] = at << 6;
            RequestId::hashed(bytes)
        })
    }

    fn kept(gauge: &Gauge, second: u64) -> Vec<RequestId> {
        requests()
            .filter(|request| gauge.admits(*request, 10, second))
            .collect()
    }

    #[test]
    fn all_is_kept_of_an_app_that_logs_as_much_as_it_may() {
        let gauge = Gauge::new(2560);
        for second in 0..3 {
            assert_eq!(kept(&gauge, second).len(), 256);
        }
        assert_eq!(gauge.dropped(), 0);
    }

    #[test]
    fn a_share_is_kept_of_one_that_logs_more() {
        let (gauge, other) = (Gauge::new(640), Gauge::new(640));
        assert_eq!(kept(&gauge, 7).len(), 256, "nobody knew");
        let quarter = kept(&gauge, 8);
        assert_eq!(quarter.len(), 64);
        assert_eq!(gauge.dropped(), 192);
        assert_eq!(gauge.dropped(), 0, "told once");
        assert_eq!(kept(&gauge, 9).len(), 64, "what is not kept counts");
        let _first = kept(&other, 1);
        assert_eq!(kept(&other, 2), quarter, "the same on every node");
        assert_eq!(kept(&gauge, 11).len(), 256, "it was silent for a second");
        gauge.drop_one();
        assert_eq!(gauge.dropped(), 193);
    }

    #[test]
    fn apps_side_by_side_share_what_they_may_log() {
        let one = Gauge::new(2560);
        let two = one.beside();
        assert_eq!((kept(&one, 1).len(), kept(&two, 1).len()), (256, 256));
        let half = kept(&one, 2);
        assert_eq!(half.len(), 128);
        assert_eq!(kept(&two, 2), half, "the same requests of both");
        two.drop_one();
        assert_eq!((one.dropped(), two.dropped()), (128, 129));
    }
}
