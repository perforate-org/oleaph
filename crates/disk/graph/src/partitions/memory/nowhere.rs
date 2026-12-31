//! In place of the file of pages let go of, where there are no files: every
//! page stays in memory.

use bytes::Bytes;

/// A place in no file: there is none.
#[derive(Debug, Clone)]
pub(super) enum Slot {}

impl Slot {
    /// The page there: never asked, as there is none.
    #[expect(clippy::unused_self, reason = "as a slot in a file is read")]
    pub(super) const fn read(&self) -> Bytes {
        Bytes::new()
    }
}
