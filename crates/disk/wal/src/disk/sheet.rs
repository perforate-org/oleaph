//! Writing a file that is put in place whole.

use std::fmt;
use std::fs::File;
use std::io::{self, Read as _, Write};
use std::num::NonZeroU64;
use std::path::Path;

use super::{Reach, sync};

/// How much is written before it is synced. What a file system holds of a
/// large file when that is synced makes the syncs of other files wait, as
/// those of a log do: 256 MiB some 0.4 s, and this much some milliseconds.
const STRETCH: usize = 1 << 20;

/// A file being written, synced on the way so that no other sync waits long.
/// It is durable only once it is whole.
pub struct Sheet<'file> {
    file: &'file mut File,
    path: &'file Path,
    /// How much of the stretch is left to write.
    left: usize,
    goes_on: GoesOn<'file>,
}

/// Asked after each stretch whether the file is still wanted: an error ends
/// the writing of it, as that of a large one may take long.
pub type GoesOn<'asks> = &'asks dyn Fn() -> io::Result<()>;

impl fmt::Debug for Sheet<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sheet")
            .field("path", &self.path)
            .field("left", &self.left)
            .finish_non_exhaustive()
    }
}

impl<'file> Sheet<'file> {
    /// Over `file`, at `path`, which is empty, written as long as it `goes_on`.
    pub(super) const fn new(
        file: &'file mut File,
        path: &'file Path,
        goes_on: GoesOn<'file>,
    ) -> Self {
        Self {
            file,
            path,
            left: STRETCH,
            goes_on,
        }
    }

    /// Writes the `len` bytes `source` holds from its cursor on: the file system
    /// copies them, and may share them instead.
    ///
    /// # Errors
    ///
    /// When they cannot be read or written, or `source` ends before.
    pub fn copy(&mut self, source: &File, len: u64) -> io::Result<()> {
        let mut rest = len;
        while let Some(more) = NonZeroU64::new(rest) {
            let some = more.get().min(u64::try_from(self.left).unwrap_or(u64::MAX));
            let copied = io::copy(&mut source.take(some), self.file)?;
            if copied != some {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            rest = rest.saturating_sub(copied);
            self.wrote(usize::try_from(copied).unwrap_or(STRETCH))?;
        }
        Ok(())
    }

    /// Syncs what was written once the stretch ends with the `written` bytes
    /// written last.
    fn wrote(&mut self, written: usize) -> io::Result<()> {
        self.left = self.left.saturating_sub(written);
        if self.left == 0 {
            sync(self.file, self.path, Reach::Data)?;
            self.left = STRETCH;
            (self.goes_on)()?;
        }
        Ok(())
    }
}

impl Write for Sheet<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.file.write(buf.get(..self.left).unwrap_or(buf))?;
        self.wrote(written)?;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::{ErrorKind, Seek as _, SeekFrom, Write as _};

    use super::{STRETCH, Sheet};

    #[test]
    fn a_write_ends_where_the_stretch_does() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        let mut file = std::fs::File::create(&path).unwrap();
        let mut sheet = Sheet::new(&mut file, &path, &|| Ok(()));
        assert_eq!(sheet.write(&[1; 7]).unwrap(), 7);
        let long = vec![2; STRETCH + 9];
        assert_eq!(sheet.write(&long).unwrap(), STRETCH - 7, "the rest of it");
        assert_eq!(sheet.write(&long).unwrap(), STRETCH, "the next");
        sheet.write_all(&long).unwrap();
        let whole = std::fs::read(&path).unwrap();
        assert_eq!(whole.len(), 3 * STRETCH + 9);
        assert!(whole.iter().skip(7).all(|byte| *byte == 2));
    }

    #[test]
    fn a_file_no_longer_wanted_is_written_no_further_than_its_stretch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        let mut file = std::fs::File::create(&path).unwrap();
        let stretches = Cell::new(0);
        let goes_on = || {
            stretches.set(stretches.get() + 1);
            if stretches.get() < 2 {
                Ok(())
            } else {
                Err(ErrorKind::Interrupted.into())
            }
        };
        let mut sheet = Sheet::new(&mut file, &path, &goes_on);
        assert!(format!("{sheet:?}").contains("file"), "it says which");
        assert_eq!(sheet.write(&vec![1; STRETCH]).unwrap(), STRETCH);
        let ended = sheet.write(&vec![1; 2 * STRETCH]).unwrap_err();
        assert_eq!(ended.kind(), ErrorKind::Interrupted);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 2 << 20);
    }

    #[test]
    fn a_part_of_another_file_is_copied_over_stretches() {
        let dir = tempfile::tempdir().unwrap();
        let [from, to] = ["from", "to"].map(|name| dir.path().join(name));
        let held: Vec<u8> = (0..=250).cycle().take(2 * STRETCH + 50).collect();
        std::fs::write(&from, &held).unwrap();
        let mut source = std::fs::File::open(&from).unwrap();
        let mut file = std::fs::File::create(&to).unwrap();
        let mut sheet = Sheet::new(&mut file, &to, &|| Ok(()));
        sheet.write_all(b"head").unwrap();
        let _at = source.seek(SeekFrom::Start(10)).unwrap();
        let len = 2 * STRETCH + 30;
        sheet.copy(&source, u64::try_from(len).unwrap()).unwrap();
        let whole = std::fs::read(&to).unwrap();
        assert_eq!(whole.get(..4), Some(&b"head"[..]));
        assert!(whole.get(4..) == held.get(10..10 + len), "the same bytes");
        let short = sheet.copy(&source, 11).unwrap_err();
        assert_eq!(short.kind(), ErrorKind::UnexpectedEof, "ten are left");
    }
}
