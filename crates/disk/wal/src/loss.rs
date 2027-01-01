//! Whether a disk still gives back what was written to it and synced.
//!
//! What it lost, only another replica can bring back; what cannot be read
//! for another reason may read well another time.

use std::fs::{self, File};
use std::io;
use std::path::Path;

use oleaph_codec::DecodeError;

/// Whether `error`, of a read of a file that was synced, says that the
/// disk lost it or a part of it: the file is gone or shorter, or a sector
/// does not read.
#[must_use]
pub fn unread(error: &io::Error) -> bool {
    /// `EIO`, for which the standard library has no name.
    const UNREAD: i32 = 5;
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::UnexpectedEof
    ) || (cfg!(unix) && error.raw_os_error() == Some(UNREAD))
}

/// Whether `error` says that what a disk gave is not what was written there.
///
/// Its checksum or its first bytes are wrong then, or its end is gone. What
/// else is wrong comes from a build that writes otherwise.
#[must_use]
pub const fn misread(error: DecodeError) -> bool {
    matches!(
        error,
        DecodeError::Checksum | DecodeError::Magic | DecodeError::Truncated
    )
}

/// How long the checksum is that ends what [`summed`] gives.
const SUM: usize = 32;

/// `bytes`, and after them their checksum, for a file whose name says nothing
/// of what it holds. `context` tells the files of one kind from those of
/// others, and is fixed forever.
#[must_use]
pub fn summed(context: &str, mut bytes: Vec<u8>) -> Vec<u8> {
    let sum = blake3::derive_key(context, &bytes);
    bytes.extend_from_slice(&sum);
    bytes
}

/// What [`summed`] made of the same `context`, of which `bytes` were read.
///
/// # Errors
///
/// [`DecodeError::Checksum`] when they are not what was written.
pub fn checked(context: &str, mut bytes: Vec<u8>) -> Result<Vec<u8>, DecodeError> {
    let body = bytes.len().checked_sub(SUM);
    let body = body.and_then(|body| {
        let (held, sum) = bytes.split_at_checked(body)?;
        (blake3::derive_key(context, held) == *sum).then_some(body)
    });
    bytes.truncate(body.ok_or(DecodeError::Checksum)?);
    Ok(bytes)
}

/// The name of the file that says a directory's files lost something.
const SPOILT: &str = "SPOILT";

/// Notes next to the file at `path` that a part of it is lost.
///
/// Whoever reads such a part only now and then, long after it opened the
/// file, so tells whoever opens it next: see [`is_spoilt`].
pub fn spoil(path: &Path) {
    // One that cannot be written changes nothing for whoever reads: it
    // fails all the same.
    let _noted = File::create(path.with_file_name(SPOILT));
}

/// Whether a part of a file in `dir`, or in a directory in it, was found to
/// be lost: see [`spoil`].
///
/// # Errors
///
/// When `dir` is there and cannot be read.
pub fn is_spoilt(dir: &Path) -> io::Result<bool> {
    if dir.join(SPOILT).exists() {
        return Ok(true);
    }
    let entries = match fs::read_dir(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.path().join(SPOILT).exists() {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use std::io;

    use oleaph_codec::DecodeError;

    use super::{checked, is_spoilt, misread, spoil, summed, unread};

    #[test]
    fn a_file_with_a_changed_byte_or_a_missing_end_is_not_what_was_written() {
        let written = summed("a", b"state".to_vec());
        assert_eq!(checked("a", written.clone()).unwrap(), b"state");
        assert_eq!(checked("b", written.clone()), Err(DecodeError::Checksum));
        for at in 0..written.len() {
            let mut changed = written.clone();
            changed[at] ^= 1;
            assert_eq!(checked("a", changed), Err(DecodeError::Checksum), "{at}");
            let short = written[..at].to_vec();
            assert_eq!(checked("a", short), Err(DecodeError::Checksum), "{at}");
        }
    }

    #[test]
    fn a_directory_is_spoilt_once_a_file_in_it_or_one_below_lost_something() {
        let root = tempfile::tempdir().unwrap();
        for below in ["file", "graph/file"] {
            let dir = root.path().join(below.replace('/', "-"));
            assert!(!is_spoilt(&dir).unwrap(), "not there");
            let path = dir.join(below);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"held").unwrap();
            assert!(!is_spoilt(&dir).unwrap(), "whole");
            spoil(&path);
            assert!(is_spoilt(&dir).unwrap(), "{below}");
        }
    }

    #[test]
    fn what_is_gone_or_does_not_read_is_lost_and_what_may_read_later_is_not() {
        let gone = [io::ErrorKind::NotFound, io::ErrorKind::UnexpectedEof];
        assert!(gone.map(io::Error::from).iter().all(unread));
        // The same number is a file that may not be opened on Windows.
        let sector = io::Error::from_raw_os_error(5);
        assert_eq!(unread(&sector), cfg!(unix), "a bad sector");
        let later = [io::ErrorKind::PermissionDenied, io::ErrorKind::StorageFull];
        assert!(!later.map(io::Error::from).iter().any(unread));
        assert!(misread(DecodeError::Checksum) && misread(DecodeError::Magic));
        assert!(misread(DecodeError::Truncated));
        assert!(!misread(DecodeError::Invalid), "another build wrote it");
    }
}
