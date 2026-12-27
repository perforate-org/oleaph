//! The names of files, which say what they hold.

use std::fmt;
use std::str::FromStr;

use oleaph_coding::Form;
use oleaph_objects::ObjectKey;
use serde::{Deserialize, Serialize};

/// How many hexadecimal digits a file's name starts with.
const DIGITS: usize = 64;

/// The most characters of a file's extension.
const MOST_EXTENSION: usize = 16;

/// The extensions that no file has: a key that ends with one is that of a form
/// of a file.
const OF_FORMS: [&str; 2] = ["br", "dcz"];

/// The name of a file, which says what it holds.
///
/// It is the SHA-256 of its content in lowercase hexadecimal, and its
/// extension, of lowercase letters and digits, if it has one, which is neither
/// `br` nor `dcz`. So a file never changes, and two versions of an app share
/// those that are alike.
///
/// ```
/// use oleaph_deploy::FileName;
///
/// let name = format!("{}.js", "0a".repeat(32));
/// assert_eq!(name.parse::<FileName>()?.to_string(), name);
/// assert!("app.js".parse::<FileName>().is_err());
/// # Ok::<(), oleaph_deploy::Misnamed>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FileName(String);

/// A text that is no [`FileName`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "not a file's name: the SHA-256 of its content in lowercase hexadecimal, and its extension"
)]
#[non_exhaustive]
pub struct Misnamed;

impl FileName {
    /// The key it is kept under in `form`, if a key can say so.
    pub(crate) fn key(&self, form: &Form) -> Option<ObjectKey> {
        form.at(&self.0).parse().ok()
    }

    /// The file whose content has the hash `digits`, with the extension of
    /// this one.
    pub(crate) fn of(&self, digits: &str) -> Option<Self> {
        let extension = self.0.get(DIGITS..)?;
        format!("{digits}{extension}").parse().ok()
    }

    /// The hash its name starts with.
    fn digits(&self) -> &str {
        self.0.get(..DIGITS).unwrap_or_default()
    }

    /// What changed since it, as a form of another file.
    pub(crate) fn since(&self) -> Form {
        Form::Since(self.digits().to_owned())
    }

    /// The files that what lies at `key` may be, in some form.
    pub(crate) fn behind(key: &ObjectKey) -> impl Iterator<Item = Self> {
        Form::files(key.as_str()).filter_map(|name| name.parse().ok())
    }

    /// Whether it is the name of what `body` holds.
    pub(crate) fn names(&self, body: &[u8]) -> bool {
        Form::since(body) == self.since()
    }
}

impl FromStr for FileName {
    type Err = Misnamed;

    fn from_str(name: &str) -> Result<Self, Misnamed> {
        let (hash, extension) = name.split_at_checked(DIGITS).ok_or(Misnamed)?;
        let hashed = hash
            .bytes()
            .all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f'));
        let plain = extension.is_empty()
            || extension.strip_prefix('.').is_some_and(|extension| {
                let spelled = |sign: u8| matches!(sign, b'0'..=b'9' | b'a'..=b'z');
                (1..=MOST_EXTENSION).contains(&extension.len())
                    && extension.bytes().all(spelled)
                    && !OF_FORMS.contains(&extension)
            });
        if hashed && plain {
            Ok(Self(name.to_owned()))
        } else {
            Err(Misnamed)
        }
    }
}

impl TryFrom<String> for FileName {
    type Error = Misnamed;

    fn try_from(name: String) -> Result<Self, Misnamed> {
        name.parse()
    }
}

impl From<FileName> for String {
    fn from(name: FileName) -> Self {
        name.0
    }
}

impl fmt::Display for FileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
