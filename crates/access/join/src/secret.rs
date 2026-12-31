//! Secrets on disk, each 32 random bytes that only the owner can read:
//! the node's, `<dir>/node.secret`, and an operator's, in a file of its
//! own that stays off the operator's nodes.

use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use oleaph_crypto::{DualSecret, NodeSecret, from_hex, to_hex};
use oleaph_wal::disk::create_dir_all;
use zeroize::Zeroizing;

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

/// What the text of a client's secret starts with, so that people, and the
/// tools that look for secrets in what is about to be published, know it.
const MARK: &str = "oleaph_sk_";

/// A client's secret as text, for where a file is not at hand: `oleaph_sk_`,
/// and 64 hex digits. `Debug` shows nothing of it.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretText(Zeroizing<[u8; 32]>);

impl SecretText {
    /// A new one.
    ///
    /// # Errors
    ///
    /// When the system has no randomness.
    pub fn draw() -> io::Result<Self> {
        drawn().map(Self)
    }

    /// The text to keep it as.
    #[must_use]
    pub fn reveal(&self) -> String {
        format!("{MARK}{}", to_hex(self.0.as_slice()))
    }

    /// The secret.
    #[must_use]
    pub fn secret(&self) -> NodeSecret {
        NodeSecret::from_seed(*self.0)
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretText").finish_non_exhaustive()
    }
}

/// A text is no secret of a client's. It does not say which text: that may be
/// most of a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "the key of a client is `{MARK}` and 64 hex digits, as `oleaph key <dir> --secret` prints it"
)]
#[non_exhaustive]
pub struct NoSecret;

impl FromStr for SecretText {
    type Err = NoSecret;

    fn from_str(text: &str) -> Result<Self, NoSecret> {
        let hex = text.trim().strip_prefix(MARK).ok_or(NoSecret)?;
        let seed = from_hex(hex).map(Zeroizing::new).ok_or(NoSecret)?;
        let seed = seed.as_slice().try_into().map_err(|_| NoSecret)?;
        Ok(Self(Zeroizing::new(seed)))
    }
}

/// 32 bytes at random.
fn drawn() -> io::Result<Zeroizing<[u8; 32]>> {
    let mut seed = Zeroizing::new([0_u8; 32]);
    getrandom::fill(seed.as_mut_slice()).map_err(io::Error::other)?;
    Ok(seed)
}

/// The file of a secret `S`.
#[derive(Debug, Clone)]
pub struct SecretFile<S> {
    path: PathBuf,
    of_seed: fn([u8; 32]) -> S,
}

impl SecretFile<NodeSecret> {
    /// The one of the node whose directory is `dir`.
    #[must_use]
    pub fn of_node(dir: &Path) -> Self {
        Self {
            path: dir.join(FILE),
            of_seed: NodeSecret::from_seed,
        }
    }

    /// The secret, created when there is none, as is the directory.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or written, has the wrong length, or the
    /// system has no randomness.
    pub fn load_or_create(&self) -> io::Result<(NodeSecret, Origin)> {
        self.path.parent().map_or(Ok(()), create_dir_all)?;
        self.load_or_draw()
    }

    /// The secret as text, created when there is none, as is the directory.
    ///
    /// # Errors
    ///
    /// As [`load_or_create`](Self::load_or_create).
    pub fn text(&self) -> io::Result<SecretText> {
        let (_, _origin) = self.load_or_create()?;
        let seed = seed(&self.path, fs::read(&self.path)?)?;
        Ok(SecretText(Zeroizing::new(seed)))
    }
}

impl SecretFile<DualSecret> {
    /// An operator's, at `path`.
    #[must_use]
    pub fn of_operator(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            of_seed: DualSecret::from_seed,
        }
    }

    /// The secret, created when there is none, in a directory that is there.
    ///
    /// # Errors
    ///
    /// As for a node's.
    pub fn load_or_create(&self) -> io::Result<(DualSecret, Origin)> {
        self.load_or_draw()
    }
}

impl<S> SecretFile<S> {
    /// The secret, which must be there.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or has the wrong length.
    pub fn load(&self) -> io::Result<S> {
        seed(&self.path, fs::read(&self.path)?).map(self.of_seed)
    }

    /// The secret, drawn and written when there is none.
    fn load_or_draw(&self) -> io::Result<(S, Origin)> {
        // A path such as `operator.key` names a file in the working directory,
        // whose entry is synced as the parent of its absolute path.
        let path = std::path::absolute(&self.path)?;
        let dir = path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} names no file", path.display()),
            )
        })?;
        let (seed, origin) = seed_at(dir, &path)?;
        Ok(((self.of_seed)(seed), origin))
    }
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
            let seed = drawn()?;
            let mut file = owner_only().open(path)?;
            file.write_all(seed.as_slice())?;
            file.sync_all()?;
            // The file's entry too: an owner that came back without it
            // would make itself a new identity.
            oleaph_wal::sync_dir(dir)?;
            Ok((*seed, Origin::Created))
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
    use super::{FILE, NoSecret, Origin, SecretFile, SecretText};

    #[test]
    fn a_secret_as_text_is_the_one_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = SecretFile::of_node(&dir.path().join("client"));
        let text = file.text().unwrap();
        assert_eq!(text.secret(), file.load().unwrap());
        assert_eq!(text.reveal().parse(), Ok(text.clone()));
        assert_eq!(format!(" {}\n", text.reveal()).parse(), Ok(text.clone()));
        assert_eq!(format!("{text:?}"), "SecretText { .. }");
        assert_ne!(SecretText::draw().unwrap(), SecretText::draw().unwrap());
    }

    #[test]
    fn what_is_no_secret_is_not_repeated() {
        let whole = SecretText::draw().unwrap().reveal();
        let cut = whole.get(..whole.len() - 2).unwrap();
        for wrong in ["", "oleaph_sk_", "oleaph_sk_xy", cut] {
            assert_eq!(wrong.parse::<SecretText>(), Err(NoSecret), "{wrong}");
        }
        assert!(
            NoSecret
                .to_string()
                .contains("`oleaph_sk_` and 64 hex digits")
        );
    }

    #[test]
    fn a_secret_is_created_once_and_then_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let node = |name| SecretFile::of_node(&dir.path().join(name));
        let (created, first) = node("n1").load_or_create().unwrap();
        assert_eq!(first, Origin::Created, "created");
        let (loaded, second) = node("n1").load_or_create().unwrap();
        assert_eq!(second, Origin::Loaded, "loaded");
        assert_eq!(loaded, created, "the same secret");
        assert_eq!(node("n1").load().unwrap(), created, "there");
        assert!(node("n2").load().is_err(), "not made");
        let (other, _) = node("n2").load_or_create().unwrap();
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
        assert!(node("n2").load_or_create().is_err(), "bad length");
    }

    #[test]
    fn an_operator_s_secret_is_a_file_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operator.secret");
        let file = SecretFile::of_operator(&path);
        let (created, first) = file.load_or_create().unwrap();
        assert_eq!(first, Origin::Created, "created");
        let (loaded, second) = file.load_or_create().unwrap();
        assert_eq!(
            (loaded, second),
            (created.clone(), Origin::Loaded),
            "loaded"
        );
        assert_eq!(file.load().unwrap(), created, "existing");
        assert!(
            SecretFile::of_operator(&dir.path().join("none"))
                .load()
                .is_err(),
            "no file"
        );
        assert_eq!(
            std::fs::read(&path).unwrap().len(),
            32,
            "32 bytes in the file"
        );
    }
}
