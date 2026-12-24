//! Files read and written at a place on Windows.

use std::fs::File;
use std::io;
use std::os::windows::fs::FileExt;

use super::At;
use crate::bytes::len_u64;

/// Windows moves the cursor along, which nothing here goes by, and has no
/// calls that go on until all is read or written.
impl At for File {
    fn read_at(&self, buf: &mut [u8], at: u64) -> io::Result<usize> {
        FileExt::seek_read(self, buf, at)
    }

    fn read_exact_at(&self, mut buf: &mut [u8], mut at: u64) -> io::Result<()> {
        while !buf.is_empty() {
            let read = match At::read_at(self, buf, at) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            buf = buf.get_mut(read..).unwrap_or_default();
            at = at.saturating_add(len_u64(read));
        }
        Ok(())
    }

    fn write_all_at(&self, mut bytes: &[u8], mut at: u64) -> io::Result<()> {
        while !bytes.is_empty() {
            let written = match FileExt::seek_write(self, bytes, at) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => written,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            bytes = bytes.get(written..).unwrap_or_default();
            at = at.saturating_add(len_u64(written));
        }
        Ok(())
    }
}
