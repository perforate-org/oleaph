//! Keys that tell how many of them are read.

use std::borrow::Cow;
use std::convert::Infallible;
use std::ops::Bound;
use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_codec::Order;

use crate::state::{Depth, Footprint, History, Keys, Memory, Record};
use crate::version::Version;

/// Keys in memory that count the records walked.
pub(super) struct Walked(Memory, AtomicU64);

impl From<Memory> for Walked {
    fn from(keys: Memory) -> Self {
        Self(keys, AtomicU64::new(0))
    }
}

impl Walked {
    /// How many were since the last time it told.
    pub(super) fn steps(&self) -> u64 {
        self.1.swap(0, Ordering::Relaxed)
    }
}

impl Keys for Walked {
    type Error = Infallible;
    type Range<'a> = Box<dyn Iterator<Item = Result<Record<'a>, Infallible>> + 'a>;

    fn versions(&self, key: &[u8], depth: Depth) -> Result<Option<History<'_>>, Infallible> {
        self.0.versions(key, depth)
    }

    fn walk<'a>(
        &'a self,
        order: Order,
        bounds: (Bound<&[u8]>, Bound<&[u8]>),
        depth: Depth,
    ) -> Self::Range<'a> {
        Box::new(self.0.walk(order, bounds, depth).inspect(|_| {
            let _before = self.1.fetch_add(1, Ordering::Relaxed);
        }))
    }

    fn count(&self) -> u64 {
        self.0.count()
    }

    fn first_holding(
        &self,
        order: Order,
        bounds: (Bound<&[u8]>, Bound<&[u8]>),
        newest: Version,
    ) -> Result<Option<Cow<'_, [u8]>>, Infallible> {
        self.0.first_holding(order, bounds, newest)
    }

    fn footprint(&self, newest: Version) -> Result<Footprint, Infallible> {
        self.0.footprint(newest)
    }

    fn reaching(&self, bytes: u64, newest: Version) -> Result<Option<Cow<'_, [u8]>>, Infallible> {
        self.0.reaching(bytes, newest)
    }
}
