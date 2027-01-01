//! Reads and writes at a place in a file, alike on every system.

use std::io;

#[cfg(not(any(unix, windows)))]
mod none;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

/// A file read and written at places the caller names. Threads that share
/// it do not disturb each other: none relies on where the file's cursor is.
pub trait At {
    /// Reads into `buf` what the file holds from `at` on, and says how many
    /// bytes that was: fewer than `buf` has room for near the file's end.
    ///
    /// # Errors
    ///
    /// When the file cannot be read.
    fn read_at(&self, buf: &mut [u8], at: u64) -> io::Result<usize>;

    /// Fills `buf` with what the file holds from `at` on.
    ///
    /// # Errors
    ///
    /// When the file cannot be read, or ends before.
    fn read_exact_at(&self, buf: &mut [u8], at: u64) -> io::Result<()>;

    /// Writes all of `bytes` from `at` on.
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::At as _;

    #[test]
    fn a_file_is_read_and_written_where_the_caller_says() {
        let file = tempfile::tempfile().unwrap();
        file.write_all_at(b"0123456789", 0).unwrap();
        file.write_all_at(b"ab", 4).unwrap();
        let mut some = [0; 4];
        file.read_exact_at(&mut some, 3).unwrap();
        assert_eq!(&some, b"3ab6", "from the middle, past the cursor");
        assert_eq!(file.read_at(&mut some, 8).unwrap(), 2, "near the end");
        assert_eq!(some.get(..2), Some(&b"89"[..]), "what is left");
        let error = file.read_exact_at(&mut some, 8).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof, "too much");
    }
}
