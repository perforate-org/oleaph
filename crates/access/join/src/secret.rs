//! Secrets on disk, each 32 random bytes that only the owner can read:
//! the node's, `<dir>/node.secret`, and an operator's, in a file of its
//! own that stays off the operator's nodes.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use oleaph_crypto::{DualSecret, NodeSecret};

const FILE: &str = "node.secret";

/// Whether the secret was there or made just now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Origin {
    /// Read from the directory.
    Loaded,
    /// Generated and written to the directory.
    Created,
}

/// The secret in `dir`, created when there is none.
///
/// # Errors
///
/// When the file cannot be read or written, has the wrong length, or the
/// system has no randomness.
pub fn load_or_create(dir: &Path) -> io::Result<(NodeSecret, Origin)> {
    oleaph_wal::disk::create_dir_all(dir)?;
    let (seed, origin) = seed_at(dir, &dir.join(FILE))?;
    Ok((NodeSecret::from_seed(seed), origin))
}

/// The operator's secret in the file `path`, created when there is none.
///
/// # Errors
///
/// As [`load_or_create`].
pub fn operator(path: &Path) -> io::Result<(DualSecret, Origin)> {
    // A path such as `operator.key` names a file in the working directory,
    // whose entry is synced as the parent of its absolute path.
    let path = std::path::absolute(path)?;
    let dir = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} names no file", path.display()),
        )
    })?;
    let (seed, origin) = seed_at(dir, &path)?;
    Ok((DualSecret::from_seed(seed), origin))
}

/// The operator's secret in the file `path`, which must be there.
///
/// # Errors
///
/// When the file cannot be read or has the wrong length.
pub fn existing_operator(path: &Path) -> io::Result<DualSecret> {
    seed(path, fs::read(path)?).map(DualSecret::from_seed)
}

/// `bytes`, read from `path`, as a seed.
fn seed(path: &Path, bytes: Vec<u8>) -> io::Result<[u8; 32]> {
    bytes.try_into().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not 32 bytes", path.display()),
        )
    })
}

/// The 32 bytes in `path`, in `dir`, written there when there are none.
fn seed_at(dir: &Path, path: &Path) -> io::Result<([u8; 32], Origin)> {
    match fs::read(path) {
        Ok(bytes) => Ok((seed(path, bytes)?, Origin::Loaded)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut seed = [0_u8; 32];
            getrandom::fill(&mut seed).map_err(io::Error::other)?;
            let mut file = owner_only().open(path)?;
            file.write_all(&seed)?;
            file.sync_all()?;
            // The file's entry too: an owner that came back without it
            // would make itself a new identity.
            oleaph_wal::sync_dir(dir)?;
            Ok((seed, Origin::Created))
        }
        Err(error) => Err(error),
    }
}

/// Options that create a new file only the owner can read.
fn owner_only() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    let _new = options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let _private = options.mode(0o600);
    }
    options
}

#[cfg(test)]
mod tests {
    use super::{FILE, Origin, existing_operator, load_or_create, operator};

    #[test]
    fn a_secret_is_created_once_and_then_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let (created, first) = load_or_create(&dir.path().join("n1")).unwrap();
        assert_eq!(first, Origin::Created, "created");
        let (loaded, second) = load_or_create(&dir.path().join("n1")).unwrap();
        assert_eq!(second, Origin::Loaded, "loaded");
        assert_eq!(loaded, created, "the same secret");
        let (other, _) = load_or_create(&dir.path().join("n2")).unwrap();
        assert_ne!(other, created, "random");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.path().join("n1").join(FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "owner only");
        }
        std::fs::write(dir.path().join("n2").join(FILE), b"short").unwrap();
        assert!(
            load_or_create(&dir.path().join("n2")).is_err(),
            "bad length"
        );
    }

    #[test]
    fn an_operator_s_secret_is_a_file_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operator.secret");
        let (created, first) = operator(&path).unwrap();
        assert_eq!(first, Origin::Created, "created");
        let (loaded, second) = operator(&path).unwrap();
        assert_eq!(
            (loaded, second),
            (created.clone(), Origin::Loaded),
            "loaded"
        );
        assert_eq!(existing_operator(&path).unwrap(), created, "existing");
        assert!(
            existing_operator(&dir.path().join("none")).is_err(),
            "no file"
        );
        assert_eq!(
            std::fs::read(&path).unwrap().len(),
            32,
            "32 bytes in the file"
        );
    }
}
