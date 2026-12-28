//! The format that an app's data is written in, and since when.

use oleaph_codec::{DecodeError, Reader};
use oleaph_data::Format;

use crate::command::body::Digest;

/// How many stamps each install of an app has to itself: more than it uses.
const CHANGES: u64 = 1 << 32;

/// The format that every version of an app writes the app's data in, whatever
/// newer ones it knows, so that those which run beside it can read it.
///
/// It goes by the stamps of the app's records, which each change of what the
/// app runs or writes raises: `specs/shapes` checks why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Writing {
    format: Format,
    /// The stamp of the last change of the format, or 0 when there was none.
    changed: u64,
    /// That of the last change of any kind.
    stamp: u64,
}

impl Writing {
    /// That of an app whose data was only ever in the first format.
    pub const FIRST: Self = Self {
        format: Format::FIRST,
        changed: 0,
        stamp: 0,
    };

    /// That of an app as the space's install of the number `install` puts it
    /// there, whose data, if it has any, is all in `format`. Its stamps come
    /// after those of every app that was installed there before, so that a shard
    /// which has yet to hear that one of the same name went takes them.
    #[must_use]
    pub const fn begun(format: Format, install: u64) -> Self {
        Self {
            format,
            changed: 0,
            stamp: install.saturating_mul(CHANGES),
        }
    }

    /// The format.
    #[must_use]
    pub const fn format(self) -> Format {
        self.format
    }

    /// The stamp of the last change of the format, or 0 when there was none.
    #[must_use]
    pub const fn changed(self) -> u64 {
        self.changed
    }

    /// The stamp of the last change.
    #[must_use]
    pub const fn stamp(self) -> u64 {
        self.stamp
    }

    /// The same after a change of something else.
    #[must_use]
    pub const fn stamped(self) -> Self {
        Self {
            stamp: self.stamp.saturating_add(1),
            ..self
        }
    }

    /// The next, which writes `format`: what was written before may be in
    /// another.
    #[must_use]
    pub const fn switched(self, format: Format) -> Self {
        let stamp = self.stamp.saturating_add(1);
        Self {
            format,
            changed: stamp,
            stamp,
        }
    }

    /// Appends `format u32 | changed u64 | stamp u64`.
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.format.get().to_le_bytes());
        out.extend_from_slice(&self.changed.to_le_bytes());
        out.extend_from_slice(&self.stamp.to_le_bytes());
    }

    /// Reads what [`Writing::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode, or the format changed after the last change.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let writing = Self {
            format: Format::new(reader.read()?),
            changed: reader.read()?,
            stamp: reader.read()?,
        };
        if writing.changed > writing.stamp {
            return Err(DecodeError::Invalid);
        }
        Ok(writing)
    }
}

/// A version of an app as its calls run it: what it is, and the format that it
/// writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Release {
    digest: Digest,
    writing: Format,
}

impl Release {
    /// The version of `digest`, which writes the format `writing`.
    #[must_use]
    pub const fn new(digest: Digest, writing: Format) -> Self {
        Self { digest, writing }
    }

    /// The digest of its body.
    #[must_use]
    pub const fn digest(self) -> Digest {
        self.digest
    }

    /// The format that it writes.
    #[must_use]
    pub const fn writing(self) -> Format {
        self.writing
    }

    /// Appends `digest | format u32`.
    pub fn encode(self, out: &mut Vec<u8>) {
        self.digest.encode(out);
        out.extend_from_slice(&self.writing.get().to_le_bytes());
    }

    /// Reads what [`Release::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it does not decode.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            digest: Digest::decode(reader)?,
            writing: Format::new(reader.read()?),
        })
    }
}

/// The version of a body that keeps no data, or none that ever changed.
impl From<Digest> for Release {
    fn from(digest: Digest) -> Self {
        Self::new(digest, Format::FIRST)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;
    use oleaph_data::Format;

    use super::{Release, Writing};
    use crate::command::body::Digest;

    #[test]
    fn a_change_raises_the_stamp_and_only_one_of_the_format_says_so() {
        let of = |writing: Writing| (writing.format().get(), writing.changed(), writing.stamp());
        assert_eq!(of(Writing::FIRST), (1, 0, 0));
        let ran = Writing::FIRST.stamped();
        assert_eq!(of(ran), (1, 0, 1));
        let switched = ran.switched(Format::new(3));
        assert_eq!(of(switched), (3, 2, 2));
        assert_eq!(of(switched.stamped()), (3, 2, 3));
    }

    #[test]
    fn an_install_comes_after_all_that_the_one_before_changed() {
        let before = Writing::begun(Format::new(3), 1);
        assert_eq!((before.format().get(), before.changed()), (3, 0));
        let changed = before.stamped().switched(Format::new(4));
        let next = Writing::begun(Format::FIRST, 2);
        assert!(next.stamp() > changed.stamp());
        assert!(before.stamp() > Writing::FIRST.stamp());
    }

    #[test]
    fn what_changed_after_the_last_change_does_not_decode() {
        let read = |writing: Writing| {
            let mut encoded = Vec::new();
            writing.encode(&mut encoded);
            let mut reader = Reader::new(&encoded);
            let read = Writing::decode(&mut reader);
            reader.finish().and(read)
        };
        let switched = Writing::FIRST.stamped().switched(Format::new(3)).stamped();
        assert_eq!(read(switched), Ok(switched));
        let wrong = Writing {
            changed: 4,
            ..switched
        };
        assert!(read(wrong).is_err());
    }

    #[test]
    fn a_release_is_a_body_and_the_format_it_writes() {
        let digest = Digest::component(b"shop");
        let release = Release::new(digest, Format::new(2));
        assert_eq!((release.digest(), release.writing().get()), (digest, 2));
        assert_ne!(release, Release::from(digest));
        let mut encoded = Vec::new();
        release.encode(&mut encoded);
        assert_eq!(Release::decode(&mut Reader::new(&encoded)), Ok(release));
    }
}
