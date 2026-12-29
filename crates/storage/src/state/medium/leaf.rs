//! What the leaf of a key holds in the tree over a state.
//!
//! ```text
//! leaf: newest version u64 | 0, or 1 and the root of the tree over the
//!       versions before it [32] | what the newest wrote
//! what a version wrote: 0 for a removal, or 1 and the value
//! ```
//!
//! A state keeps thousands of versions of a key written often, for the reads
//! at an earlier one, and most reads are of the newest. So the leaf holds
//! the newest alone, and names those before it by the root of a tree of
//! their own, which has a leaf for each: the version, `u64` big-endian, with
//! the digest of what it wrote. A proof of a read then shows the newest, and
//! at an earlier version a [`Past`] beside it: the one version read, and that
//! no other lies between. A write moves one version into the tree below, and
//! hashes nothing of the rest.

mod older;
mod past;
mod row;

pub use self::older::{Forgotten, Older};
pub use self::past::{Past, Unshown};
use self::row::{digest, label, tag, wrote};

use std::borrow::Cow;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::{Digest, Stand};

use crate::state::medium::versions::{Before, Row};
use crate::state::{Version, Versions};

/// The leaf of a key: its newest version, and the root over those before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLeaf<'a> {
    newest: Row<'a>,
    older: Option<Digest>,
}

impl<'a> KeyLeaf<'a> {
    /// That of a key written last by `newest`, and before it by `older`.
    pub(super) fn over(newest: Row<'a>, older: &Older) -> Self {
        Self {
            newest,
            older: older.root(),
        }
    }

    /// The same, where `older` are at hand.
    pub(super) fn of(newest: Row<'a>, older: Before<'_>) -> Self {
        Self {
            newest,
            older: root(older),
        }
    }

    /// Its content, in parts.
    fn parts<T>(&self, of: impl FnOnce([&[u8]; 5]) -> T) -> T {
        let (version, value) = &self.newest;
        let value = value.as_deref();
        of([
            &version.get().to_le_bytes(),
            if self.older.is_some() { &[1] } else { &[0] },
            self.older.as_ref().map_or(&[], |root| root.as_bytes()),
            tag(value),
            value.unwrap_or_default(),
        ])
    }

    /// The digest of its content: what the tree has for the key.
    #[must_use]
    pub fn digest(&self) -> Digest {
        self.parts(Digest::of_parts)
    }

    /// Its content.
    #[must_use]
    pub fn content(&self) -> Vec<u8> {
        self.parts(|parts| parts.concat())
    }

    /// Reads all of `content`, as [`KeyLeaf::content`] gives it, in a state
    /// whose newest version is `newest`.
    ///
    /// # Errors
    ///
    /// When it ends early, a tag is unknown, or the key was written later than
    /// that.
    pub fn read(content: &'a [u8], newest: Version) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(content);
        let version = Version::new(reader.read()?);
        if version > newest {
            return Err(DecodeError::Invalid);
        }
        let older = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Digest::new(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        let value = wrote(reader.take(reader.remaining())?)?;
        Ok(Self {
            newest: (version, value.map(Cow::Borrowed)),
            older,
        })
    }

    /// Whether a read at `at` needs a [`Past`] beside it: it sees a version
    /// before the newest, if any.
    #[must_use]
    pub fn looks_back(&self, at: Version) -> bool {
        self.older.is_some() && at < self.newest.0
    }

    /// The value the key had at version `at`, if it had one, where `past`
    /// shows what the leaf does not.
    ///
    /// The versions that a state forgot are not in the leaf either: whoever
    /// asks finds out first that it still reads at `at`.
    ///
    /// # Errors
    ///
    /// [`Unshown`] when `past` does not show it, or is there though the leaf
    /// does.
    pub fn at<'p>(
        &'p self,
        at: Version,
        past: Option<&'p Past>,
    ) -> Result<Option<&'p [u8]>, Unshown> {
        let newest = self.newest.0;
        match (self.older.filter(|_| at < newest), past) {
            (Some(root), Some(past)) => past.at(root, at),
            (None, None) => Ok(self.newest.1.as_deref().filter(|_| newest <= at)),
            (Some(_), None) | (None, Some(_)) => Err(Unshown::Content),
        }
    }
}

/// The root of the tree over the versions `older`, oldest first, if there
/// are any.
fn root(older: Before<'_>) -> Option<Digest> {
    let rows: Vec<_> = older
        .after(None)
        .into_iter()
        .map(|(version, value)| (label(version), digest(value.as_deref())))
        .collect();
    let leaves = rows
        .iter()
        .map(|(version, digest)| Stand::leaf(version, *digest));
    Stand::over(leaves).map(|all| all.hash())
}

/// The digest of the leaf of a key whose versions `encoded` holds, as
/// [`Versions::encode`] writes them: `None` for bytes it does not write.
#[must_use]
pub(super) fn named(encoded: &[u8]) -> Option<Digest> {
    let mut reader = Reader::new(encoded);
    let versions = Versions::decode(&mut reader, Version::new(u64::MAX)).ok()?;
    reader.finish().ok()?;
    let (newest, older) = versions.until(versions.newest()).split_last()?;
    Some(KeyLeaf::of(newest, older).digest())
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_crypto::merkle::Digest;
    use proptest::prelude::*;

    use super::{KeyLeaf, Older, Past, Unshown, named};
    use crate::state::{History, Versions};
    use crate::version::Version;

    /// What is done to a key: written, or removed, some versions later, and
    /// forgotten but for the last few versions.
    type Step = (u64, Option<Vec<u8>>, Option<u64>);

    fn steps() -> impl Strategy<Value = Vec<Step>> {
        let value = proptest::option::weighted(0.8, proptest::collection::vec(any::<u8>(), 0..40));
        let step = (0..4_u64, value, proptest::option::weighted(0.6, 0..12_u64));
        proptest::collection::vec(step, 1..40)
    }

    /// The histories of a key as `steps` go, with its newest version.
    fn histories(steps: Vec<Step>) -> Vec<Versions> {
        let mut versions = Versions::default();
        let mut newest = 1;
        let mut all = Vec::new();
        for (later, value, kept) in steps {
            newest = later.saturating_add(newest);
            versions.write(Version::new(newest), value.map(Vec::into_boxed_slice));
            if let Some(kept) = kept {
                let _forgot = versions.forget(Version::new(newest.saturating_sub(kept)));
            }
            all.push(versions.clone());
        }
        all
    }

    fn encoded(history: &History<'_>) -> Vec<u8> {
        let mut out = Vec::new();
        history.encode(&mut out).unwrap();
        out
    }

    /// What shows a read at `at` of `history`.
    fn shown(history: &History<'_>, older: &Older, at: Version) -> Past {
        Past::of(history.until(at).map(|(read, _)| read), older, at)
    }

    fn round_trip(past: &Past) -> Past {
        let mut out = Vec::new();
        past.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        let read = Past::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        read
    }

    /// `values` written at versions 10, 20, 30 and so on.
    fn tens(values: &[&str]) -> Versions {
        let mut versions = Versions::default();
        for (value, at) in values.iter().zip((10..).step_by(10)) {
            versions.write(Version::new(at), Some(value.as_bytes().into()));
        }
        versions
    }

    proptest! {
        /// A leaf reads back, is the one its encoded versions name, and
        /// shows at every version what the key held.
        #[test]
        fn a_leaf_shows_what_its_key_held(steps in steps()) {
            for versions in histories(steps) {
                let history = History::from(&versions);
                let mut older = Older::then(None, &[], history.rows().1).into_owned();
                let leaf = history.leaf(&mut older);
                prop_assert_eq!(leaf.digest(), history.digest());
                prop_assert_eq!(named(&encoded(&history)), Some(leaf.digest()));
                let content = leaf.content();
                prop_assert_eq!(Digest::of(&content), leaf.digest());
                prop_assert_eq!(KeyLeaf::read(&content, versions.newest()), Ok(leaf.clone()));
                for at in (0..=versions.newest().get().saturating_add(1)).map(Version::new) {
                    let is_older = at < versions.newest() && versions.count() > 1;
                    let past = is_older.then(|| shown(&history, &older, at));
                    prop_assert!(leaf.at(at, past.as_ref()) == Ok(versions.at(at).as_deref()));
                    let read = past.as_ref().map(round_trip);
                    prop_assert_eq!(&read, &past);
                    let needless = shown(&history, &older, at);
                    let other = past.is_none().then_some(&needless);
                    prop_assert_eq!(leaf.at(at, other), Err(Unshown::Content));
                }
            }
        }
    }

    #[test]
    fn what_no_history_is_has_no_name() {
        let versions = tens(&["a", "b"]);
        let history = History::from(&versions);
        let whole = encoded(&history);
        assert!(named(&whole).is_some());
        assert_eq!(named(&[&whole[..], &[0]].concat()), None, "more after it");
        assert_eq!(named(&whole[..whole.len() - 1]), None, "cut");
        assert_eq!(named(&0_u32.to_le_bytes()), None, "no version");
        let leaf = history.leaf(&mut Older::default());
        assert_eq!(named(&leaf.content()), None, "a leaf");
    }

    #[test]
    fn a_leaf_with_more_or_less_does_not_read() {
        let versions = tens(&["a", "b"]);
        let history = History::from(&versions);
        let content = history.leaf(&mut Older::default()).content();
        let newest = versions.newest();
        assert!(KeyLeaf::read(&content, newest).is_ok());
        let before = Version::new(newest.get().saturating_sub(1));
        assert_eq!(KeyLeaf::read(&content, before), Err(DecodeError::Invalid));
        let mut other = content.clone();
        other[8] = 2;
        assert_eq!(KeyLeaf::read(&other, newest), Err(DecodeError::Tag(2)));
        other = content.clone();
        other[41] = 0;
        assert_eq!(
            KeyLeaf::read(&other, newest),
            Err(DecodeError::Trailing),
            "a removal"
        );
        other[41] = 3;
        assert_eq!(KeyLeaf::read(&other, newest), Err(DecodeError::Tag(3)));
        assert_eq!(
            KeyLeaf::read(&content[..41], newest),
            Err(DecodeError::Truncated)
        );
    }
}
