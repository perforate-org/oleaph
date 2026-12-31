//! Whether a member's disk still gives back the states it kept.

use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};

use oleaph_field::FieldError;
use oleaph_storage::PagedError;
use oleaph_wal::loss;

use crate::rejection::Fault;

/// What the checksum of a file is derived in. Fixed forever.
const CHECKSUM: &str = "oleaph 2026-12 bft state file";

/// A file is not what was written.
#[derive(Debug, thiserror::Error)]
#[error("{path} is damaged: {what}")]
struct Damaged {
    path: PathBuf,
    what: &'static str,
}

/// That the file at `path` is not what was written, as `what` says.
pub(super) fn damaged(path: &Path, what: &'static str) -> io::Error {
    let path = path.to_owned();
    io::Error::new(io::ErrorKind::InvalidData, Damaged { path, what })
}

/// `bytes`, and after them their checksum, for a file whose name says nothing
/// of what it holds.
pub(super) fn summed(bytes: Vec<u8>) -> Vec<u8> {
    loss::summed(CHECKSUM, bytes)
}

/// What [`summed`] wrote to the file at `path`, of which `bytes` were read.
///
/// # Errors
///
/// When they are not what was written.
pub(super) fn checked(path: &Path, bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    loss::checked(CHECKSUM, bytes).map_err(|_| damaged(path, "its checksum is wrong"))
}

/// Whether `error` says that the disk lost a state it kept, or a part of one.
///
/// One that is as it was written, and does not read, comes from another build:
/// that is no loss. Nor is what may read well another time.
pub(crate) fn is_loss(error: &io::Error) -> bool {
    /// `error`, if it is of that kind.
    fn of<E: Error + 'static>(error: &io::Error) -> Option<&E> {
        error.get_ref()?.downcast_ref()
    }
    loss::unread(error)
        || of::<Damaged>(error).is_some()
        || of::<PagedError>(error).is_some_and(PagedError::is_loss)
        || of::<Fault>(error).is_some_and(Fault::is_loss)
        || of::<FieldError>(error).is_some_and(FieldError::is_loss)
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::Path;

    use oleaph_codec::DecodeError;
    use oleaph_field::FieldError;
    use oleaph_storage::PagedError;

    use super::{checked, is_loss, summed};
    use crate::rejection::Fault;

    #[test]
    fn a_state_that_is_not_what_was_written_is_lost() {
        let path = Path::new("7.state");
        let mut written = summed(b"state".to_vec());
        assert_eq!(checked(path, written.clone()).unwrap(), b"state");
        written[2] ^= 1;
        assert!(is_loss(&checked(path, written).unwrap_err()));
    }

    #[test]
    fn what_another_build_wrote_or_may_read_later_is_no_loss() {
        let field = |error| FieldError::Damaged {
            path: "1.field".into(),
            error,
        };
        assert!(is_loss(&io::Error::other(field(DecodeError::Checksum))));
        assert!(is_loss(&io::Error::other(PagedError::from(field(
            DecodeError::Checksum
        )))));
        let fault = Fault::from(PagedError::from(field(DecodeError::Checksum)));
        assert!(is_loss(&fault.into()));
        assert!(is_loss(&io::ErrorKind::NotFound.into()));
        for error in [
            io::Error::other(field(DecodeError::Tag(9))),
            Fault::from(PagedError::from(field(DecodeError::Tag(9)))).into(),
            io::Error::new(io::ErrorKind::InvalidData, DecodeError::Tag(9)),
            io::ErrorKind::PermissionDenied.into(),
        ] {
            assert!(!is_loss(&error), "{error}");
        }
    }
}
