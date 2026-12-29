//! The last of a key's versions, read and written over at the front of what a
//! disk holds of them: those before it stay as they are.

use std::io;

use oleaph_codec::{DecodeError, Reader};

use super::rows::{Tag, patched};
use crate::version::Version;

/// How many versions a key has, and the last of them: what comes first where
/// [`Versions::encode`](super::Versions::encode) wrote them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::state) struct Front<'a> {
    count: u32,
    newest: Version,
    value: Option<&'a [u8]>,
}

impl<'a> Front<'a> {
    /// How many bytes the count of the versions takes.
    pub(in crate::state) const COUNT: usize = size_of::<u32>();

    /// How many bytes the count, the last version, its tag and the length of
    /// its value take, if it has one: the value begins after them.
    pub(in crate::state) const HEAD: usize =
        Self::COUNT + size_of::<u64>() + size_of::<u8>() + size_of::<u32>();

    /// How many bytes it takes in all, told by the first [`Front::HEAD`] of
    /// what holds the versions, or all if there are fewer.
    ///
    /// # Errors
    ///
    /// When they end early, or hold no versions.
    pub(in crate::state) fn len(head: &[u8]) -> Result<usize, DecodeError> {
        let mut reader = Reader::new(head);
        let (_, _, tag) = Self::start(&mut reader)?;
        if tag == Tag::Removed {
            return Ok(Self::HEAD.saturating_sub(size_of::<u32>()));
        }
        let len = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
        Ok(Self::HEAD.saturating_add(len))
    }

    /// The count, and the last version with what it did.
    fn start(reader: &mut Reader<'_>) -> Result<(u32, Version, Tag), DecodeError> {
        let count = reader.read()?;
        let newest = Version::new(reader.read()?);
        let tag = Tag::read(reader)?;
        // The last one has no other to be made out of.
        if count == 0 || tag == Tag::Patched {
            return Err(DecodeError::Invalid);
        }
        Ok((count, newest, tag))
    }

    /// That of the versions that `bytes` begin.
    ///
    /// # Errors
    ///
    /// When they end early, or hold no versions.
    pub(in crate::state) fn read(bytes: &'a [u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let (count, newest, tag) = Self::start(&mut reader)?;
        let value = match tag {
            Tag::Removed => None,
            Tag::Whole | Tag::Patched => Some(reader.bytes()?),
        };
        Ok(Self {
            count,
            newest,
            value,
        })
    }

    /// The version that wrote the key last.
    pub(in crate::state) const fn newest(self) -> Version {
        self.newest
    }

    /// The value it wrote: `None` when it removed the key.
    pub(in crate::state) const fn value(self) -> Option<&'a [u8]> {
        self.value
    }

    /// The horizon at which the versions are [due](super::Versions::due) once
    /// `version` is over them, if it is another than before.
    pub(in crate::state) fn due_under(self, version: Version) -> Option<Version> {
        (self.count == 1).then_some(version)
    }

    /// How many of the first bytes to put others in place of, and which, for
    /// `version`, which is newer and wrote `wrote`, to be over the versions.
    ///
    /// # Errors
    ///
    /// When there are too many versions, or a value is too long, for its
    /// prefix.
    pub(in crate::state) fn under(
        self,
        version: Version,
        wrote: Option<&[u8]>,
    ) -> io::Result<(usize, Vec<u8>)> {
        let count = self.count.checked_add(1);
        let count = count.ok_or_else(|| io::Error::other("too many versions"))?;
        let mut put = count.to_le_bytes().to_vec();
        put.extend_from_slice(&version.get().to_le_bytes());
        let tag = wrote.map_or(Tag::Removed, |_| Tag::Whole);
        tag.encode(wrote, &mut put)?;
        let patch = self
            .value
            .and_then(|value| patched(self.newest, value, wrote));
        let Some((value, patch)) = self.value.zip(patch) else {
            return Ok((Self::COUNT, put));
        };
        put.extend_from_slice(&self.newest.get().to_le_bytes());
        Tag::Patched.encode(Some(&patch), &mut put)?;
        Ok((Self::HEAD.saturating_add(value.len()), put))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use proptest::prelude::*;

    use super::Front;
    use crate::state::Versions;
    use crate::state::medium::versions::Stored;
    use crate::version::Version;

    /// Later versions with what they wrote: values that change a little or a
    /// lot from one to the next, or none.
    fn writes() -> impl Strategy<Value = Vec<(u64, Option<Vec<u8>>)>> {
        let value = prop_oneof![
            1 => Just(None),
            6 => (0..4_u8, 80..90_usize).prop_map(|(byte, len)| {
                Some([vec![7; len], vec![byte]].concat())
            }),
            3 => prop::collection::vec(any::<u8>(), 0..90).prop_map(Some),
        ];
        prop::collection::vec((1..3_u64, value), 1..150)
    }

    fn encoded(versions: &Versions) -> Vec<u8> {
        let mut out = Vec::new();
        versions.encode(&mut out).unwrap();
        out
    }

    proptest! {
        /// A version put over others at their front leaves the bytes that
        /// all of them encode to, and is due when they are.
        #[test]
        fn a_version_put_over_others_encodes_as_with_them(writes in writes()) {
            let mut versions = Versions::default();
            let mut held: Vec<u8> = Vec::new();
            let mut newest = 0_u64;
            for (later, wrote) in writes {
                newest = newest.saturating_add(later);
                let version = Version::new(newest);
                let due = versions.due();
                versions.write(version, wrote.clone().map(Vec::into_boxed_slice));
                if held.is_empty() {
                    held = encoded(&versions);
                } else {
                    let front = Front::read(&held).unwrap();
                    let moved = versions.due().filter(|after| due != Some(*after));
                    prop_assert_eq!(front.due_under(version), moved);
                    let (first, put) = front.under(version, wrote.as_deref()).unwrap();
                    held = [put.as_slice(), &held[first..]].concat();
                }
                prop_assert_eq!(&held, &encoded(&versions));

                let head = held.get(..Front::HEAD).unwrap_or(&held);
                let alone = &held[..Front::len(head).unwrap()];
                let front = Front::read(alone).unwrap();
                prop_assert_eq!((front.newest(), front.value()), (version, wrote.as_deref()));
                let last = Stored::last(alone, version).unwrap();
                prop_assert_eq!((last.newest(), last.value()), (version, wrote.as_deref()));
                prop_assert_eq!(last.count(), 1);
            }
        }
    }

    /// What no versions encode to is not taken for the front of some.
    #[test]
    fn no_front_is_read_out_of_no_versions() {
        let row = |count: u32, tag: u8| {
            let version = 5_u64.to_le_bytes();
            let bytes = [&count.to_le_bytes()[..], &version, &[tag], &[0; 4]].concat();
            (Front::len(&bytes), Front::read(&bytes).map(Front::newest))
        };
        let refused = |error| (Err(error), Err(error));
        assert_eq!(row(1, 0), (Ok(13), Ok(Version::new(5))), "a removal");
        assert_eq!(row(1, 1), (Ok(17), Ok(Version::new(5))), "an empty value");
        assert_eq!(row(0, 1), refused(DecodeError::Invalid), "no versions");
        assert_eq!(row(1, 2), refused(DecodeError::Invalid), "a patch");
        assert_eq!(Front::len(&[1; 12]), Err(DecodeError::Truncated));
    }
}
