//! A model a node holds as a file, named by its digest.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use glev_infer::assets::Layout;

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

    /// Whether the file's bytes have the expected digest, read a block at
    /// a time: for a model that another program loads from the path, such
    /// as a judge's weights.
    ///
    /// # Errors
    ///
    /// [`LoadError::Read`] when the file cannot be read,
    /// [`LoadError::Mismatch`] when its bytes hash to another digest.
    pub fn verify(&self) -> Result<(), LoadError> {
        let found = fs::File::open(&self.path)
            .and_then(Digest::of_read)
            .map_err(|source| LoadError::Read {
                path: self.path.clone(),
                source,
            })?;
        self.expect(found)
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
        self.expect(Digest::of(&bytes))?;
        Ok(bytes)
    }

    /// What `load` makes of the tokenizer and the weight pack in the file, a
    /// `GLEVEMB1` image: both behind one header.
    ///
    /// # Errors
    ///
    /// As [`Self::read`]; [`LoadError::Malformed`] when the bytes are no
    /// such image, or `load` refuses them.
    pub(crate) fn image<T>(
        &self,
        load: impl FnOnce(&[u8], &[u8]) -> Result<T, String>,
    ) -> Result<T, LoadError> {
        let image = self.read()?;
        let (tokenizer, pack) = parts(&image)?;
        load(tokenizer, pack).map_err(LoadError::Malformed)
    }

    /// Whether `found` is the expected digest.
    fn expect(&self, found: Digest) -> Result<(), LoadError> {
        if found == self.digest {
            Ok(())
        } else {
            Err(LoadError::Mismatch {
                path: self.path.clone(),
                expected: self.digest,
                found,
            })
        }
    }
}

/// The tokenizer and the weight pack of a `GLEVEMB1` image.
fn parts(image: &[u8]) -> Result<(&[u8], &[u8]), LoadError> {
    let malformed = || LoadError::Malformed("not a GLEVEMB1 image".into());
    let (header, _) = image.split_first_chunk().ok_or_else(malformed)?;
    let layout = Layout::parse(header).map_err(LoadError::Malformed)?;
    if u64::try_from(image.len()) != Ok(layout.image_len()) {
        return Err(LoadError::Malformed(
            "the image's length is not the one its header gives".into(),
        ));
    }
    let part = |(start, len): (u64, u64)| {
        let start = usize::try_from(start).ok()?;
        let end = start.checked_add(usize::try_from(len).ok()?)?;
        image.get(start..end)
    };
    let tokenizer = part(layout.tokenizer()).ok_or_else(malformed)?;
    let pack = part(layout.pack()).ok_or_else(malformed)?;
    Ok((tokenizer, pack))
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

    #[test]
    fn a_file_is_verified_a_block_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model");
        // Longer than a block, so read in several.
        let weights: Vec<u8> = (0..3_000_000_u32).map(|n| n.to_le_bytes()[0]).collect();
        fs::write(&path, &weights).unwrap();
        ModelFile::new(&path, Digest::of(&weights))
            .verify()
            .unwrap();
        assert!(matches!(
            ModelFile::new(&path, Digest::of(b"weights")).verify(),
            Err(LoadError::Mismatch { .. })
        ));
        assert!(matches!(
            ModelFile::new(dir.path().join("absent"), Digest::of(b"")).verify(),
            Err(LoadError::Read { .. })
        ));
    }
}
