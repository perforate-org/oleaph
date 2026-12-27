//! The forms in which a file lies beside itself.

use std::fmt::Write as _;

use sha2::{Digest as _, Sha256};

use crate::Coding;

/// A form of a file that is kept under a key, which the key of the form
/// starts with.
///
/// ```
/// use oleaph_coding::Form;
///
/// assert_eq!(Form::Whole.at("a.js"), "a.js");
/// assert_eq!(Form::Brotli.at("a.js"), "a.js.br");
/// let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
/// assert_eq!(Form::since(b"abc").at("a.js"), format!("a.js.{hash}.dcz"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Form {
    /// What changed since another file. It holds that file's SHA-256, in
    /// hexadecimal.
    Since(String),
    /// In Brotli.
    Brotli,
    /// The file itself.
    Whole,
}

impl Form {
    /// What changed since the file `older`.
    #[must_use]
    pub fn since(older: &[u8]) -> Self {
        Self::since_hash(&Sha256::digest(older))
    }

    /// What changed since the file whose SHA-256 is `hash`.
    #[must_use]
    pub fn since_hash(hash: &[u8]) -> Self {
        Self::Since(hash.iter().fold(String::new(), |mut hex, byte| {
            let _infallible = write!(hex, "{byte:02x}");
            hex
        }))
    }

    /// The key of the file at `key` in this form.
    #[must_use]
    pub fn at(&self, key: &str) -> String {
        match self {
            Self::Since(older) => format!("{key}.{older}.dcz"),
            Self::Brotli => format!("{key}.br"),
            Self::Whole => key.to_owned(),
        }
    }

    /// The keys of the files that `key` may be of in some form: its own, for
    /// [`Form::Whole`], and what [`Form::at`] may have been given.
    pub fn files(key: &str) -> impl Iterator<Item = &str> {
        let brotli = key.strip_suffix(".br");
        let since = key
            .strip_suffix(".dcz")
            .and_then(|file| file.rsplit_once('.'));
        let since = since.map(|(file, _older)| file);
        [Some(key), brotli, since].into_iter().flatten()
    }

    /// How the file is coded in it, if it is.
    #[must_use]
    pub const fn coding(&self) -> Option<Coding> {
        match self {
            Self::Since(_) => Some(Coding::DictionaryZstandard),
            Self::Brotli => Some(Coding::Brotli),
            Self::Whole => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Form;
    use crate::Coding;

    #[test]
    fn a_form_lies_beside_the_file_and_says_its_coding() {
        let since = Form::since_hash(&[0x0a, 0xff]);
        let coded = Some(Coding::DictionaryZstandard);
        for (form, key, coding) in [
            (Form::Whole, "a.js", None),
            (Form::Brotli, "a.js.br", Some(Coding::Brotli)),
            (since, "a.js.0aff.dcz", coded),
        ] {
            assert_eq!((form.at("a.js").as_str(), form.coding()), (key, coding));
            let files: Vec<&str> = Form::files(key).collect();
            assert_eq!(files.first(), Some(&key));
            assert_eq!(files.last(), Some(&"a.js"));
        }
    }
}
