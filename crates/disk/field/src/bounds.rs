//! Which keys a field is of.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::Reach;

/// The keys from one, on to before another, or on to the last of all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bounds {
    start: Vec<u8>,
    end: Option<Vec<u8>>,
}

impl Bounds {
    /// Every key.
    pub const ALL: Self = Self {
        start: Vec::new(),
        end: None,
    };

    /// The keys from `start` on to before `end`, if there is one.
    #[must_use]
    pub const fn new(start: Vec<u8>, end: Option<Vec<u8>>) -> Self {
        Self { start, end }
    }

    /// The first key.
    #[must_use]
    pub fn start(&self) -> &[u8] {
        &self.start
    }

    /// The first key after them, if there is one.
    #[must_use]
    pub fn end(&self) -> Option<&[u8]> {
        self.end.as_deref()
    }

    /// Whether every key that belongs in a subtree from `first` to `last`
    /// is one of them.
    pub(crate) fn hold(&self, first: &[u8], last: &[u8]) -> bool {
        Reach::new(first, last).is_within(&self.start, self.end())
    }

    /// Whether `parts` lie side by side and are of the same keys together.
    pub(crate) fn are_all_of(&self, parts: impl IntoIterator<Item = Self>) -> bool {
        let mut next = Some(self.start.clone());
        let side_by_side = parts.into_iter().all(|part| {
            let is_next = next.as_ref() == Some(&part.start);
            next = part.end;
            is_next
        });
        side_by_side && next == self.end
    }

    pub(crate) fn write(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, &self.start)?;
        out.push(u8::from(self.end.is_some()));
        self.end.iter().try_for_each(|end| put_bytes(out, end))
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let start = reader.bytes()?.to_vec();
        let end = match reader.read::<u8>()? {
            0 => None,
            1 => Some(reader.bytes()?.to_vec()),
            tag => return Err(DecodeError::Tag(tag)),
        };
        Ok(Self { start, end })
    }
}
