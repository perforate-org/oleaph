//! A model a node holds as a file, named by its digest.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::digest::Digest;

/// A model file and the digest its bytes must have.
///
/// The digest is what names the model: a node configured with it reads
/// nothing else, whatever lies at the path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFile {
    path: PathBuf,
    digest: Digest,
}

impl ModelFile {
    /// The model at `path` whose bytes hash to `digest`.
    pub fn new(path: impl Into<PathBuf>, digest: Digest) -> Self {
        Self {
            path: path.into(),
            digest,
        }
    }

    /// Where the file lies.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The digest the file's bytes must have.
    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }

    /// The file's bytes, once their digest is the expected one.
    ///
    /// # Errors
    ///
    /// [`LoadError::Read`] when the file cannot be read,
    /// [`LoadError::Mismatch`] when its bytes hash to another digest.
    pub(crate) fn read(&self) -> Result<Vec<u8>, LoadError> {
        let bytes = fs::read(&self.path).map_err(|source| LoadError::Read {
            path: self.path.clone(),
            source,
        })?;
        let found = Digest::of(&bytes);
        if found == self.digest {
            Ok(bytes)
        } else {
            Err(LoadError::Mismatch {
                path: self.path.clone(),
                expected: self.digest,
                found,
            })
        }
    }
}

/// Why a model could not be loaded.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LoadError {
    /// The file could not be read.
    #[error("cannot read the model file {path:?}")]
    Read {
        /// The file.
        path: PathBuf,
        /// What reading it failed with.
        source: io::Error,
    },
    /// The file's bytes are not the model the node was configured with.
    #[error("the model file {path:?} hashes to {found}, not {expected}")]
    Mismatch {
        /// The file.
        path: PathBuf,
        /// The digest the node was configured with.
        expected: Digest,
        /// The digest of the bytes found.
        found: Digest,
    },
    /// The bytes have the expected digest but are not a model this build
    /// can run.
    #[error("the model file is not a model this build can run: {0}")]
    Malformed(String),
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{LoadError, ModelFile};
    use crate::digest::Digest;

    #[test]
    fn bytes_with_the_expected_digest_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model");
        fs::write(&path, b"weights").unwrap();
        let file = ModelFile::new(&path, Digest::of(b"weights"));
        assert_eq!(file.read().unwrap(), b"weights", "the file's bytes");
        assert_eq!(file.path(), path, "the path it was given");
    }

    #[test]
    fn bytes_with_another_digest_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model");
        fs::write(&path, b"other weights").unwrap();
        let file = ModelFile::new(&path, Digest::of(b"weights"));
        match file.read() {
            Err(LoadError::Mismatch {
                expected, found, ..
            }) => {
                assert_eq!(expected, Digest::of(b"weights"), "the configured digest");
                assert_eq!(found, Digest::of(b"other weights"), "the digest found");
            }
            other => panic!("expected a mismatch, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_file_is_a_read_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = ModelFile::new(dir.path().join("absent"), Digest::of(b""));
        assert!(
            matches!(file.read(), Err(LoadError::Read { .. })),
            "nothing to read"
        );
    }
}
