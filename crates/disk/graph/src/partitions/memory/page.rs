//! One page of a memory: in memory, in the file of pages let go of, or in
//! both.

use std::ops::Range;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use bytes::{Bytes, BytesMut};

use super::PAGE;
#[cfg(feature = "replica")]
use super::Resting;
use super::Slot;

/// How many pages of a memory are not in memory.
#[derive(Debug, Default)]
pub(super) struct Away(AtomicUsize);

impl Away {
    /// How many they are.
    pub(super) fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }

    /// One more went.
    pub(super) fn went(&mut self) {
        let count = self.0.get_mut();
        *count = count.saturating_add(1);
    }

    /// One came back.
    fn came(&self) {
        // One that came back went before.
        let _was = self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Clone for Away {
    fn clone(&self) -> Self {
        Self(AtomicUsize::new(self.count()))
    }
}

/// A page that copies share, or do not.
///
/// How many hold its bytes is counted apart from them: 16 bytes beside them,
/// as an `Arc` has them, would make them take the next size an allocator has,
/// which is a quarter more.
#[derive(Debug, Default)]
pub(super) struct Page {
    /// Its bytes, unless they are in the file alone.
    bytes: OnceLock<Bytes>,
    /// Where the file has them, if it does.
    slot: Option<Slot>,
    /// Whether it was looked at since it was last asked.
    is_warm: AtomicBool,
}

impl Clone for Page {
    fn clone(&self) -> Self {
        Self {
            bytes: self.bytes.clone(),
            slot: self.slot.clone(),
            is_warm: AtomicBool::new(self.is_warm.load(Ordering::Relaxed)),
        }
    }
}

impl From<Bytes> for Page {
    fn from(bytes: Bytes) -> Self {
        Self {
            bytes: OnceLock::from(bytes),
            slot: None,
            is_warm: AtomicBool::new(true),
        }
    }
}

impl Page {
    /// A page of zeros.
    pub(super) fn zeros() -> Self {
        Self::from(Bytes::from(vec![0; PAGE]))
    }

    /// Its bytes, read back when they are in the file alone: one less is
    /// then `away`.
    #[inline]
    pub(super) fn bytes(&self, away: &Away) -> &Bytes {
        if !self.is_warm.load(Ordering::Relaxed) {
            self.is_warm.store(true, Ordering::Relaxed);
        }
        let here = self.bytes.get();
        here.unwrap_or_else(|| self.read_back(away))
    }

    #[cold]
    fn read_back(&self, away: &Away) -> &Bytes {
        self.bytes.get_or_init(|| {
            away.came();
            self.read()
        })
    }

    /// Its bytes, which the file has.
    fn read(&self) -> Bytes {
        let slot = self.slot.as_ref();
        slot.map_or_else(|| Bytes::from(vec![0; PAGE]), Slot::read)
    }

    /// Its bytes, wherever they are: they stay there, and it is no look at it.
    pub(super) fn glance(&self) -> Bytes {
        self.held().cloned().unwrap_or_else(|| self.read())
    }

    /// Its bytes, if they are in memory.
    #[inline]
    pub(super) fn held(&self) -> Option<&Bytes> {
        self.bytes.get()
    }

    /// Its bytes, if they are in memory and no file has them.
    #[cfg(feature = "replica")]
    pub(super) fn unfiled(&self) -> Option<&Bytes> {
        self.held().filter(|_| self.slot.is_none())
    }

    /// Whether it was looked at since this was last asked.
    pub(super) fn was_warm(&self) -> bool {
        self.is_warm.load(Ordering::Relaxed) && self.is_warm.swap(false, Ordering::Relaxed)
    }

    /// Has its bytes be found in `slot`, which has them, and let go of as
    /// `resting` says: whether they left memory.
    #[cfg(feature = "replica")]
    pub(super) fn rest(&mut self, slot: Slot, resting: Resting) -> bool {
        self.slot = Some(slot);
        resting == Resting::InFile && self.bytes.take().is_some()
    }

    /// Lets go of its bytes, if they are in memory and a file has them, or
    /// `filed` tells where one does now: whether it did.
    #[cfg(feature = "replica")]
    pub(super) fn leave(&mut self, filed: impl FnOnce() -> Option<Slot>) -> bool {
        if self.slot.is_none() {
            self.slot = filed();
        }
        self.slot.is_some() && self.bytes.take().is_some()
    }

    /// Writes `bytes` at `bounds` of it, once its bytes are no other's.
    pub(super) fn put(&mut self, bounds: Range<usize>, bytes: &[u8], away: &Away) {
        let _here = self.bytes(away);
        self.slot = None;
        let page = self.bytes.take().unwrap_or_default();
        let mut page = page
            .try_into_mut()
            .unwrap_or_else(|shared| BytesMut::from(&*shared));
        if let Some(to) = page.get_mut(bounds) {
            to.copy_from_slice(bytes);
        }
        self.bytes = OnceLock::from(page.freeze());
    }
}

#[cfg(test)]
mod tests {
    use super::{Away, Page};

    #[test]
    fn a_page_is_warm_once_it_is_looked_at() {
        let (page, away) = (Page::zeros(), Away::default());
        let twice = || [(); 2].map(|()| page.was_warm());
        assert_eq!(twice(), [true, false], "when it is new");
        let _glanced = page.glance();
        assert!(!page.was_warm(), "a glance is no look");
        let _bytes = page.bytes(&away);
        assert_eq!(twice(), [true, false], "and then no more");
    }
}
