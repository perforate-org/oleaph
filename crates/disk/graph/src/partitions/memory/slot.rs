//! Where the files have a page that need not be in memory.

use std::io::{self, Write as _};
use std::process;
use std::sync::Arc;

use bytes::Bytes;
use oleaph_pages::{PageId, Pinned};

use super::swap::Place;

/// Where a file has a page, for as long as a memory has it there.
#[derive(Debug, Clone)]
pub(crate) enum Slot {
    /// In the file of the pages let go of.
    Swapped(Arc<Place>),
    /// In a checkpoint of the graph, as page so many of its space.
    Checkpointed(Arc<Pinned>, PageId),
}

impl Slot {
    /// The page there.
    ///
    /// Where it cannot be read, the process ends, as an operating system ends
    /// one whose memory it cannot read back: what read the graph cannot go on,
    /// and must not answer by another page. A node that starts again reads
    /// its graph from its checkpoints.
    pub(super) fn read(&self) -> Bytes {
        let page = match self {
            Self::Swapped(place) => place.read(),
            Self::Checkpointed(pages, id) => pages
                .read(*id)
                .map(|page| Bytes::copy_from_slice(&page[..]))
                .map_err(io::Error::other),
        };
        page.unwrap_or_else(|error| lost(&error))
    }
}

/// Ends the process, as a page is lost.
fn lost(error: &io::Error) -> ! {
    let mut said = io::stderr().lock();
    let _said = writeln!(said, "a page of the graph cannot be read back: {error}");
    process::abort()
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::sync::Arc;

    use bytes::Bytes;

    use super::super::PAGE;
    use super::super::swap::Swap;
    use super::Slot;

    /// Set for the process that loses a page.
    const LOSES: &str = "OLEAPH_TEST_LOSES_A_PAGE";

    #[test]
    fn a_page_lost_ends_the_process() {
        let dir = tempfile::tempdir().unwrap();
        let swap = Arc::new(Swap::new(dir.path()).unwrap());
        let page = Bytes::from(vec![1; PAGE]);
        let slots = swap.write(&[page]).unwrap();
        if let Ok(how) = std::env::var(LOSES) {
            swap.lose(if how == "gone" { &[0] } else { &[4095, 4096] });
            let read = slots.into_iter().map(|place| Slot::Swapped(place).read());
            assert_eq!(read.count(), 1);
            return;
        }
        for how in ["gone", "damaged"] {
            let test = "partitions::memory::slot::tests::a_page_lost_ends_the_process";
            let mut this = Command::new(std::env::current_exe().unwrap());
            let ran = this
                .args(["--exact", test, "--nocapture"])
                .env(LOSES, how)
                .output();
            let ran = ran.unwrap();
            let said = String::from_utf8_lossy(&ran.stderr).into_owned();
            assert!(!ran.status.success(), "{how}");
            assert!(said.contains("cannot be read back"), "{how}: {said}");
        }
    }
}
