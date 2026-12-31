//! A file of the pages that memories let go of.
//!
//! It is no part of what a replica keeps: it goes with the process, and a
//! replica that starts again has its graph from its checkpoints.

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use oleaph_wal::At as _;
use parking_lot::Mutex;

use super::PAGE;

/// The places in the file that hold no page.
#[derive(Debug, Default)]
struct Free {
    /// Those before `end`.
    among: Vec<u32>,
    /// One past the last that ever held one.
    end: u32,
}

impl Free {
    /// Takes one.
    fn take(&mut self) -> io::Result<u32> {
        if let Some(at) = self.among.pop() {
            return Ok(at);
        }
        let at = self.end;
        self.end = at.checked_add(1).ok_or(io::ErrorKind::StorageFull)?;
        Ok(at)
    }

    /// Has `at` hold no page again.
    fn put(&mut self, at: u32) {
        self.among.push(at);
    }
}

/// A file of pages that memories let go of, each in a place of its own until
/// no memory has it there.
#[derive(Debug)]
pub struct Swap {
    file: File,
    free: Mutex<Free>,
}

impl Swap {
    /// A new file in `dir`, of no name, which goes with the process.
    ///
    /// # Errors
    ///
    /// When it cannot be made.
    pub fn new(dir: &Path) -> io::Result<Self> {
        Ok(Self {
            file: tempfile::tempfile_in(dir)?,
            free: Mutex::default(),
        })
    }

    /// Where a place is in the file.
    fn offset(at: u32) -> u64 {
        const LEN: u64 = 4096;
        u64::from(at).saturating_mul(LEN)
    }

    /// Writes `pages`, each to a place of its own: those places, in order.
    pub(super) fn write(self: &Arc<Self>, pages: &[Bytes]) -> io::Result<Vec<Arc<Place>>> {
        let mut places = Vec::with_capacity(pages.len());
        {
            let mut free = self.free.lock();
            for page in pages {
                places.push(Arc::new(Place {
                    swap: Arc::clone(self),
                    at: free.take()?,
                    crc: crc32c::crc32c(page),
                }));
            }
        }
        // Those that lie one after another go in one write.
        let each: Vec<(u32, &Bytes)> = places.iter().map(|place| place.at).zip(pages).collect();
        for run in each.chunk_by(|(one, _), (other, _)| one.checked_add(1) == Some(*other)) {
            let bytes: Vec<u8> = run
                .iter()
                .flat_map(|(_, page)| page.iter().copied())
                .collect();
            if let Some((first, _)) = run.first() {
                self.file.write_all_at(&bytes, Self::offset(*first))?;
            }
        }
        Ok(places)
    }

    /// Has its file be as long as each of `lens`, one after another.
    #[cfg(test)]
    pub(super) fn lose(&self, lens: &[u64]) {
        for len in lens {
            self.file.set_len(*len).unwrap();
        }
    }

    /// How many bytes its file takes.
    ///
    /// # Errors
    ///
    /// When the disk does not tell.
    pub fn size(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    fn read(&self, place: &Place) -> io::Result<Bytes> {
        let mut page = vec![0; PAGE];
        self.file.read_exact_at(&mut page, Self::offset(place.at))?;
        if crc32c::crc32c(&page) != place.crc {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(page.into())
    }
}

/// A place in the file that holds a page, until no memory has it.
#[derive(Debug)]
pub(crate) struct Place {
    swap: Arc<Swap>,
    at: u32,
    crc: u32,
}

impl Place {
    /// The page there.
    ///
    /// # Errors
    ///
    /// When it cannot be read, or is not what was written.
    pub(super) fn read(&self) -> io::Result<Bytes> {
        self.swap.read(self)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.swap.free.lock().put(self.at);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bytes::Bytes;

    use super::super::PAGE;
    use super::Swap;

    fn page(of: u8) -> Bytes {
        Bytes::from(vec![of; PAGE])
    }

    #[test]
    fn a_place_is_taken_again_once_no_memory_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let swap = Arc::new(Swap::new(dir.path()).unwrap());
        let write = |of: &[u8]| {
            let pages: Vec<Bytes> = of.iter().copied().map(page).collect();
            swap.write(&pages).unwrap()
        };
        let mut kept = write(&[1, 2, 3, 4]);
        let copy = kept.remove(1);
        let other = Arc::clone(&copy);
        drop(copy);
        let first = kept.remove(0);
        drop(first);
        let more = write(&[5, 6]);
        // One lies before those kept, and one after.
        assert_eq!(swap.size().unwrap(), 5 * 4096);
        let slots = [&[other][..], &kept, &more].concat();
        let read: Vec<Bytes> = slots.iter().map(|slot| slot.read().unwrap()).collect();
        assert_eq!(read, [2, 3, 4, 5, 6].map(page));
        drop((slots, kept, more));
        let _again = write(&[7; 5]);
        assert_eq!(swap.size().unwrap(), 5 * 4096, "no more than there was");
    }
}
