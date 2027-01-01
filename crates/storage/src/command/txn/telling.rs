//! What a transaction tells whoever listens, if it commits.

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::error::{Error, Result};
use crate::span::{Prefix, Spans};

/// A message that a transaction tells as it commits, and never if it does
/// not: it goes through the log with the transaction, and the state keeps
/// nothing of it.
///
/// It is told at its home, a key that nothing reads or writes for it: the
/// shard that holds the key tells it, each in the order that the
/// transactions commit there. So those that tell at one key are heard in one
/// order everywhere.
///
/// ```
/// use oleaph_storage::Telling;
///
/// let telling = Telling::new("home", "hello").unwrap();
/// assert_eq!((telling.home(), telling.message()), (&b"home"[..], &b"hello"[..]));
/// assert_eq!(Telling::new("home", vec![0; Telling::MOST + 1]), None);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Telling {
    home: Vec<u8>,
    message: Vec<u8>,
}

impl Telling {
    /// The most bytes of a message: what every node is sent at once.
    pub const MOST: usize = 1 << 20;

    /// `message`, told at `home`: `None` when it is longer than
    /// [`Telling::MOST`].
    #[must_use]
    pub fn new(home: impl Into<Vec<u8>>, message: impl Into<Vec<u8>>) -> Option<Self> {
        let (home, message) = (home.into(), message.into());
        (message.len() <= Self::MOST).then_some(Self { home, message })
    }

    /// The key it is told at.
    #[must_use]
    pub fn home(&self) -> &[u8] {
        &self.home
    }

    /// The message.
    #[must_use]
    pub fn message(&self) -> &[u8] {
        &self.message
    }

    /// Whether the shard of the keys in `held` tells it.
    pub(super) fn fits(&self, held: &Spans) -> bool {
        held.contains(&self.home)
    }

    /// The same, at the key of `area`.
    pub(super) fn under(self, area: &Prefix) -> Self {
        Self {
            home: area.key(&self.home),
            ..self
        }
    }

    /// Appends a 0 for no `telling`, or a 1, its home and its message, both
    /// length prefixed.
    pub(super) fn put(telling: Option<&Self>, out: &mut Vec<u8>) -> Result<()> {
        out.push(u8::from(telling.is_some()));
        let parts = telling.map(|telling| [telling.home(), telling.message()]);
        for part in parts.iter().flatten() {
            put_bytes(out, part).map_err(Error::too_large)?;
        }
        Ok(())
    }

    /// Reads what [`Telling::put`] wrote.
    pub(super) fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        match reader.read::<u8>()? {
            0 => Ok(None),
            1 => {
                let (home, message) = (reader.bytes()?, reader.bytes()?);
                let telling = Self::new(home, message).ok_or(DecodeError::Invalid)?;
                Ok(Some(telling))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader, put_bytes};
    use proptest::prelude::*;

    use super::Telling;
    use crate::span::{Prefix, Span, Spans};

    proptest! {
        #[test]
        fn one_reads_back_as_it_was_written(
            told in proptest::option::of((any::<Vec<u8>>(), any::<Vec<u8>>())),
            cut in any::<prop::sample::Index>(),
        ) {
            let telling = told.and_then(|(home, message)| Telling::new(home, message));
            let mut out = Vec::new();
            Telling::put(telling.as_ref(), &mut out).unwrap();
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Telling::read(&mut reader), Ok(telling));
            prop_assert!(reader.finish().is_ok());
            let cut = cut.index(out.len());
            prop_assert!(Telling::read(&mut Reader::new(out.get(..cut).unwrap())).is_err());
        }
    }

    #[test]
    fn one_is_no_longer_than_it_may_be() {
        let most = vec![7; Telling::MOST];
        assert!(Telling::new("home", most.clone()).is_some());
        let mut long = vec![1];
        put_bytes(&mut long, b"home").unwrap();
        put_bytes(&mut long, &[most, vec![7]].concat()).unwrap();
        let read = Telling::read(&mut Reader::new(&long));
        assert_eq!(read, Err(DecodeError::Invalid));
        let unknown = Telling::read(&mut Reader::new(&[2]));
        assert_eq!(unknown, Err(DecodeError::Tag(2)));
    }

    #[test]
    fn one_is_told_where_its_home_is() {
        let telling = Telling::new("k", "hello").unwrap();
        let held = |from: &str, to: &str| {
            Spans::from(Span::new(from, crate::span::End::Before(to.into())).unwrap())
        };
        assert!(telling.fits(&held("a", "m")));
        assert!(!telling.fits(&held("m", "z")));
        let under = telling.under(&Prefix::new("m/"));
        assert_eq!(
            (under.home(), under.message()),
            (&b"m/k"[..], &b"hello"[..])
        );
    }
}
