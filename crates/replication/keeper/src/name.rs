//! What the files of a copy are called.

use std::fmt;
use std::str::FromStr;

use oleaph_objects::Moment;

/// A text that names no file of a copy: something else that lies there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a file of a copy")]
pub(crate) struct Stray;

/// What a file is called: an id of its own, its length and the BLAKE3 of its
/// bytes, sealed as they are. Whoever holds no key can tell by it whether a
/// file is whole, and move it to another place.
///
/// Its text is `<id>-<length>-<hash>`, in hexadecimal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct FileName {
    id: [u8; 16],
    len: u64,
    hash: [u8; 32],
}

impl FileName {
    /// The name of the file of `bytes`, whose id is `id`.
    pub(crate) fn of(id: [u8; 16], bytes: &[u8]) -> Self {
        Self {
            id,
            len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            hash: *blake3::hash(bytes).as_bytes(),
        }
    }

    /// Whether `bytes` are the file so named.
    pub(crate) fn names(&self, bytes: &[u8]) -> bool {
        Self::of(self.id, bytes) == *self
    }

    /// The file's id, as text.
    pub(crate) fn id(&self) -> String {
        hex(&self.id)
    }

    /// How many bytes the file has.
    pub(crate) const fn len(&self) -> u64 {
        self.len
    }
}

impl fmt::Display for FileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{:016x}-{}", self.id(), self.len, hex(&self.hash))
    }
}

impl FromStr for FileName {
    type Err = Stray;

    fn from_str(text: &str) -> Result<Self, Stray> {
        let mut words = text.split('-');
        let (Some(id), Some(len), Some(hash), None) =
            (words.next(), words.next(), words.next(), words.next())
        else {
            return Err(Stray);
        };
        let name = Self {
            id: bytes(id).ok_or(Stray)?,
            len: u64::from_be_bytes(bytes(len).ok_or(Stray)?),
            hash: bytes(hash).ok_or(Stray)?,
        };
        Ok(name)
    }
}

/// What a page is called: the moment it is of, then its file's name, so that
/// they sort by the moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PageName {
    through: Moment,
    file: FileName,
}

impl PageName {
    /// The name of the page of the moment `through` in `file`.
    pub(crate) const fn new(through: Moment, file: FileName) -> Self {
        Self { through, file }
    }

    /// The moment it is of.
    pub(crate) const fn through(&self) -> Moment {
        self.through
    }

    /// Its file's name.
    pub(crate) const fn file(&self) -> FileName {
        self.file
    }
}

impl fmt::Display for PageName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}-{}", self.through.millis(), self.file)
    }
}

impl FromStr for PageName {
    type Err = Stray;

    fn from_str(text: &str) -> Result<Self, Stray> {
        let (through, file) = text.split_once('-').ok_or(Stray)?;
        let through = u64::from_be_bytes(bytes(through).ok_or(Stray)?);
        Ok(Self::new(Moment::from_millis(through), file.parse()?))
    }
}

/// What a file of a copy is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Chunks.
    Bundle,
    /// What the bucket held, and where its chunks lie.
    Page,
    /// Someone is about to remove files.
    Mark,
}

impl Kind {
    /// The folder of such files of the copy in `folder`.
    pub(crate) fn within(self, folder: &str) -> String {
        let kind = match self {
            Self::Bundle => "bundle",
            Self::Page => "page",
            Self::Mark => "mark",
        };
        format!("{folder}/{kind}")
    }
}

/// A file of a copy that says something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Sheet {
    /// Chunks.
    Bundle(FileName),
    /// What the bucket held.
    Page(PageName),
}

impl Sheet {
    /// What kind of file it is.
    pub(crate) const fn kind(&self) -> Kind {
        match self {
            Self::Bundle(_) => Kind::Bundle,
            Self::Page(_) => Kind::Page,
        }
    }

    /// The name of its file, but for a page's moment.
    pub(crate) const fn file(&self) -> FileName {
        match self {
            Self::Bundle(name) => *name,
            Self::Page(name) => name.file(),
        }
    }
}

impl fmt::Display for Sheet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bundle(name) => name.fmt(f),
            Self::Page(name) => name.fmt(f),
        }
    }
}

/// `bytes` in lowercase hexadecimal.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _written = write!(text, "{byte:02x}");
        text
    })
}

/// The `N` bytes that `text` writes in lowercase hexadecimal.
fn bytes<const N: usize>(text: &str) -> Option<[u8; N]> {
    let mut digits = text.chars().map(|digit| {
        let is_lower = !digit.is_ascii_uppercase();
        digit.to_digit(16).filter(|_| is_lower)
    });
    let mut bytes = [0; N];
    for byte in &mut bytes {
        let (high, low) = (digits.next()??, digits.next()??);
        *byte = u8::try_from(high.checked_mul(16)?.checked_add(low)?).ok()?;
    }
    digits.next().is_none().then_some(bytes)
}

#[cfg(test)]
mod tests {
    use oleaph_objects::Moment;
    use proptest::prelude::*;

    use super::{FileName, PageName};

    proptest! {
        #[test]
        fn names_are_read_back(id: [u8; 16], bytes: Vec<u8>, through: u64, cut in 0_usize..131) {
            let file = FileName::of(id, &bytes);
            prop_assert!(file.names(&bytes));
            prop_assert!(!file.names(&[&bytes[..], &[0]].concat()));
            prop_assert_eq!(file.to_string().parse(), Ok(file));
            let page = PageName::new(Moment::from_millis(through), file);
            let mut text = page.to_string();
            prop_assert_eq!(text.parse(), Ok(page));
            text.truncate(cut);
            prop_assert!(text.parse::<PageName>().is_err());
        }
    }

    #[test]
    fn what_else_lies_there_is_no_name() {
        let name = FileName::of([0xab; 16], b"a").to_string();
        assert!(name.parse::<FileName>().is_ok());
        for stray in [
            name.to_uppercase(),
            format!("{name}-"),
            format!("{name}0"),
            name.replace("ab-", "ag-"),
            name.replace('-', ""),
            ".part-0".to_owned(),
        ] {
            assert!(stray.parse::<FileName>().is_err(), "{stray}");
        }
    }
}
