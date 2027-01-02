//! Files read and written at a place on Unix.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use super::At;

impl At for File {
    fn read_at(&self, buf: &mut [u8], at: u64) -> io::Result<usize> {
        FileExt::read_at(self, buf, at)
    }

    fn read_exact_at(&self, buf: &mut [u8], at: u64) -> io::Result<()> {
        FileExt::read_exact_at(self, buf, at)
    }

    fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()> {
        FileExt::write_all_at(self, bytes, at)
    }

    #[cfg(target_os = "linux")]
    fn foretell(&self, range: std::ops::Range<u64>) -> io::Result<()> {
        use std::num::NonZeroU64;

        use rustix::fs::{Advice, fadvise};

        // Linux reads no more than this much ahead for one call, unless the
        // disk says otherwise.
        const MOST: NonZeroU64 = NonZeroU64::new(128 << 10).unwrap();
        let mut at = range.start;
        while let Some(left) = range.end.checked_sub(at).and_then(NonZeroU64::new) {
            fadvise(self, at, Some(left.min(MOST)), Advice::WillNeed)?;
            at = at.saturating_add(MOST.get());
        }
        Ok(())
    }
}
