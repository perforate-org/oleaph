//! The access keys an entry point takes, as a file lists them.

use std::collections::BTreeMap;
use std::str::FromStr;

use oleaph_shard::SpaceId;

use crate::s3::Access;

/// The access keys an entry point takes: for each key's id, the name of
/// the space it opens and the secret it signs with.
///
/// Its text has a key on each line, `<id> <space> <secret>`, apart
/// from blank lines and lines that start with `#`:
///
/// ```
/// use oleaph_objects::s3::Keyring;
///
/// let keyring: Keyring = "# the notes app\nNOTESAPP notes 0123456789abcdef\n".parse()?;
/// let key = keyring.get("NOTESAPP").ok_or("no key")?;
/// assert_eq!(key.space(), "notes");
/// assert!(keyring.get("0123456789abcdef").is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Keyring(BTreeMap<String, Keyed>);

/// What one access key opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keyed {
    space: String,
    secret: String,
}

/// Why a keyring's text does not read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unreadable {
    /// A line is not `<id> <space> <secret>`.
    #[error("line {0} is not `<id> <space> <secret>`")]
    Line(usize),
    /// A key's secret is shorter than [`LEAST_SECRET`] bytes.
    #[error("line {0}: the secret is shorter than {LEAST_SECRET} bytes")]
    ShortSecret(usize),
    /// Two lines name the same key.
    #[error("line {0} names a key an earlier line names")]
    Twice(usize),
}

/// The fewest bytes a key's secret may have.
pub const LEAST_SECRET: usize = 16;

impl FromStr for Keyring {
    type Err = Unreadable;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut keys = BTreeMap::new();
        for (at, line) in (1_usize..).zip(text.lines()) {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut words = line.split_whitespace();
            let (Some(id), Some(space), Some(secret), None) =
                (words.next(), words.next(), words.next(), words.next())
            else {
                return Err(Unreadable::Line(at));
            };
            if secret.len() < LEAST_SECRET {
                return Err(Unreadable::ShortSecret(at));
            }
            let keyed = Keyed {
                space: space.to_owned(),
                secret: secret.to_owned(),
            };
            if keys.insert(id.to_owned(), keyed).is_some() {
                return Err(Unreadable::Twice(at));
            }
        }
        Ok(Self(keys))
    }
}

impl Keyring {
    /// What the key `id` opens, if the keyring holds it.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Keyed> {
        self.0.get(id)
    }
}

impl Keyed {
    /// The name of the space the key opens.
    #[must_use]
    pub fn space(&self) -> &str {
        &self.space
    }

    /// The access the key gives to `space`, the one it names.
    #[must_use]
    pub fn opens(&self, space: SpaceId) -> Access {
        Access::new(space, self.secret.clone())
    }
}
