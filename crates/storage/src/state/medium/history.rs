//! A key's history as a medium lends it.

use std::borrow::Cow;
use std::io::{self, Write};

use oleaph_codec::put_bytes;
use oleaph_crypto::merkle::Digest;

use super::leaf::{KeyLeaf, Older};
use crate::state::medium::versions::{Before, Row, Stored};
use crate::state::{Footprint, Version, Versions};

/// The versions of a key's value that a medium keeps, to read.
///
/// Most keys were written once, as far as reads go back: a medium in
/// memory keeps such a small value packed beside others and lends it from
/// where it lies, so that a read copies nothing.
#[derive(Debug, Clone)]
pub struct History<'a>(Held<'a>);

/// Where the versions lie.
#[derive(Debug, Clone)]
enum Held<'a> {
    /// The only version, and its value.
    Lone(Version, &'a [u8]),
    Whole(Cow<'a, Versions>),
    /// As a disk holds them.
    Stored(Box<Stored>),
}

impl<'a> History<'a> {
    /// The history of a key written once, at `version`, with `value`.
    pub(in crate::state) const fn lone(version: Version, value: &'a [u8]) -> Self {
        Self(Held::Lone(version, value))
    }

    /// The value at version `at`, or `None` if the key had none then: lent
    /// when it is the newest.
    #[must_use]
    pub fn at(&self, at: Version) -> Option<Cow<'_, [u8]>> {
        match &self.0 {
            Held::Lone(version, value) => (*version <= at).then_some(Cow::Borrowed(value)),
            Held::Whole(versions) => versions.at(at),
            // The newest value is there without the older being read.
            Held::Stored(stored) => {
                if stored.newest() <= at {
                    stored.value().map(Cow::Borrowed)
                } else {
                    stored.versions().at(at)
                }
            }
        }
    }

    /// The value the version that wrote the key last wrote: `None` when it
    /// removed it.
    #[must_use]
    pub fn value(&self) -> Option<&[u8]> {
        match &self.0 {
            Held::Lone(_, value) => Some(value),
            Held::Whole(versions) => versions.value(),
            Held::Stored(stored) => stored.value(),
        }
    }

    /// The value at version `at`, lent when the history is.
    pub(in crate::state) fn into_value(self, at: Version) -> Option<Cow<'a, [u8]>> {
        match self.0 {
            Held::Lone(version, value) => (version <= at).then_some(Cow::Borrowed(value)),
            Held::Whole(Cow::Borrowed(versions)) => versions.at(at),
            Held::Whole(Cow::Owned(versions)) => {
                versions.at(at).map(|value| Cow::Owned(value.into_owned()))
            }
            Held::Stored(stored) => {
                let value = if stored.newest() <= at {
                    stored.into_value()
                } else {
                    stored.versions().at(at).map(Cow::into_owned)
                };
                value.map(Cow::Owned)
            }
        }
    }

    /// The version that wrote the key last.
    #[must_use]
    pub fn newest(&self) -> Version {
        match &self.0 {
            Held::Lone(version, _) => *version,
            Held::Whole(versions) => versions.newest(),
            Held::Stored(stored) => stored.newest(),
        }
    }

    /// How many versions there are.
    #[must_use]
    pub fn count(&self) -> usize {
        match &self.0 {
            Held::Lone(..) => 1,
            Held::Whole(versions) => versions.count(),
            Held::Stored(stored) => stored.count(),
        }
    }

    /// Whether the key was written at `version`.
    pub(in crate::state) fn wrote_at(&self, version: Version) -> bool {
        match &self.0 {
            Held::Lone(written, _) => *written == version,
            Held::Whole(versions) => versions.wrote_at(version),
            Held::Stored(stored) => {
                stored.newest() == version || stored.versions().wrote_at(version)
            }
        }
    }

    /// The versions as they were at `at`: those written at or before it.
    /// `None` when all were written later.
    #[must_use]
    pub fn as_of(&self, at: Version) -> Option<History<'_>> {
        match &self.0 {
            Held::Lone(version, value) => {
                (*version <= at).then_some(History(Held::Lone(*version, value)))
            }
            Held::Whole(versions) => Some(History(Held::Whole(versions.as_of(at)?))),
            Held::Stored(stored) => {
                if stored.newest() <= at {
                    Some(self.clone())
                } else {
                    Some(History(Held::Whole(stored.versions().as_of(at)?)))
                }
            }
        }
    }

    /// The bytes `key` and its history take as they are encoded.
    pub(in crate::state) fn footprint(&self, key: &[u8]) -> Footprint {
        match &self.0 {
            Held::Lone(_, value) => Footprint::of_lone(key, value),
            Held::Whole(versions) => Footprint::of(key, versions),
            Held::Stored(stored) => stored.footprint(key),
        }
    }

    /// Writes the versions as [`Versions::encode`] does.
    ///
    /// # Errors
    ///
    /// When `out` fails, or a value or the count of versions is too long
    /// for its prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        match &self.0 {
            Held::Lone(version, value) => {
                out.write_all(&1_u32.to_le_bytes())?;
                out.write_all(&version.get().to_le_bytes())?;
                out.write_all(&[1])?;
                put_bytes(out, value)
            }
            Held::Whole(versions) => versions.encode(out),
            Held::Stored(stored) => out.write_all(stored.encoded()),
        }
    }

    /// The digest of the key's [leaf](KeyLeaf): what a tree over a state has
    /// for it.
    #[must_use]
    pub fn digest(&self) -> Digest {
        let (newest, older) = self.rows();
        KeyLeaf::of(newest, older).digest()
    }

    /// The key's leaf, where `older` are its versions before the newest, as
    /// they were some time before: it brings them up to date.
    #[must_use]
    pub fn leaf(&self, older: &mut Older) -> KeyLeaf<'_> {
        let (newest, rows) = self.rows();
        older.fit(rows);
        KeyLeaf::over(newest, older)
    }

    /// The newest version with what it wrote, and those before it. A key
    /// without any was never written: as if it was removed at the start.
    pub(in crate::state) fn rows(&self) -> (Row<'_>, Before<'_>) {
        self.until(self.newest()).unwrap_or_default()
    }

    /// The newest version at or before `at` with what it wrote, and those
    /// before it, if there is one.
    pub(in crate::state) fn until(&self, at: Version) -> Option<(Row<'_>, Before<'_>)> {
        match &self.0 {
            Held::Lone(version, value) => (*version <= at)
                .then_some(((*version, Some(Cow::Borrowed(*value))), Before::default())),
            Held::Whole(versions) => versions.until(at).split_last(),
            Held::Stored(stored) => stored.versions().until(at).split_last(),
        }
    }

    /// The versions themselves, copied unless they are lent as such.
    #[must_use]
    pub fn into_versions(self) -> Cow<'a, Versions> {
        match self.0 {
            Held::Lone(version, value) => Cow::Owned(Versions::once(version, value)),
            Held::Whole(versions) => versions,
            Held::Stored(stored) => Cow::Owned(stored.into_versions()),
        }
    }

    /// The versions themselves.
    #[must_use]
    pub fn into_owned(self) -> Versions {
        self.into_versions().into_owned()
    }
}

/// Two histories are the same when their versions are, wherever they lie.
impl PartialEq for History<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.clone().into_versions() == other.clone().into_versions()
    }
}

impl Eq for History<'_> {}

impl<'a> From<&'a Versions> for History<'a> {
    fn from(versions: &'a Versions) -> Self {
        Self(Held::Whole(Cow::Borrowed(versions)))
    }
}

impl From<Stored> for History<'_> {
    fn from(stored: Stored) -> Self {
        Self(Held::Stored(Box::new(stored)))
    }
}

impl From<Versions> for History<'_> {
    fn from(versions: Versions) -> Self {
        Self(Held::Whole(Cow::Owned(versions)))
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use proptest::prelude::*;

    use super::{History, Stored};
    use crate::state::Versions;
    use crate::version::Version;

    proptest! {
        /// A lone version reads the same lent bare and as a history.
        #[test]
        fn a_lone_version_reads_as_its_history(
            written in 0_u64..4,
            at in 0_u64..4,
            value in proptest::collection::vec(any::<u8>(), 0..9),
        ) {
            let (written, at) = (Version::new(written), Version::new(at));
            let versions = Versions::once(written, &value);
            let (lone, whole) = (History::lone(written, &value), History::from(&versions));
            prop_assert_eq!(lone.at(at), whole.at(at));
            prop_assert_eq!(lone.newest(), whole.newest());
            prop_assert_eq!(lone.count(), whole.count());
            prop_assert_eq!(lone.wrote_at(at), whole.wrote_at(at));
            prop_assert_eq!(lone.as_of(at), whole.as_of(at));
            prop_assert_eq!(lone.footprint(b"key"), whole.footprint(b"key"));
            let (mut bare, mut encoded) = (Vec::new(), Vec::new());
            lone.encode(&mut bare).unwrap();
            whole.encode(&mut encoded).unwrap();
            prop_assert_eq!(bare, encoded);
            let owned = History::from(versions.clone()).into_value(at).map(Cow::into_owned);
            prop_assert_eq!(lone.clone().into_value(at), whole.clone().into_value(at));
            prop_assert_eq!(owned, lone.at(at).map(Cow::into_owned));
            prop_assert_eq!(lone.value(), whole.value());
            prop_assert_eq!(lone.into_versions(), whole.into_versions());
        }
    }

    /// What a history says of itself at `at`.
    type Said = (Option<Vec<u8>>, Option<Vec<u8>>, Option<Versions>, bool);

    fn said(history: &History<'_>, at: Version) -> Said {
        (
            history.at(at).map(Cow::into_owned),
            history.clone().into_value(at).map(Cow::into_owned),
            history.as_of(at).map(History::into_owned),
            history.wrote_at(at),
        )
    }

    proptest! {
        /// Versions as a disk holds them read as they do in memory.
        #[test]
        fn stored_versions_read_as_they_are(
            writes in proptest::collection::vec((1_u64..3, proptest::option::of(0_u8..9)), 1..20),
        ) {
            let mut versions = Versions::default();
            let mut newest = 0_u64;
            for (later, byte) in writes {
                newest = newest.saturating_add(later);
                let value = byte.map(|byte| [vec![7; 90], vec![byte]].concat().into());
                versions.write(Version::new(newest), value);
            }
            let whole = History::from(&versions);
            let mut encoded = Vec::new();
            whole.encode(&mut encoded).unwrap();
            let read = |last| Stored::new(encoded.clone(), Version::new(last));
            prop_assert!(read(newest.saturating_sub(1)).is_err(), "newer than the state");
            let stored = History::from(read(newest).unwrap());
            for at in (0..=newest).map(Version::new) {
                prop_assert_eq!(said(&stored, at), said(&whole, at));
            }
            prop_assert_eq!(stored.value(), whole.value());
            prop_assert_eq!(stored.newest(), whole.newest());
            prop_assert_eq!(Stored::due(&encoded), versions.due());
            prop_assert_eq!(stored.count(), whole.count());
            prop_assert_eq!(stored.footprint(b"key"), whole.footprint(b"key"));
            prop_assert_eq!(stored.digest(), whole.digest());
            let mut again = Vec::new();
            stored.encode(&mut again).unwrap();
            prop_assert_eq!(&again, &encoded);
            let longer = [encoded.as_slice(), &[0]].concat();
            prop_assert!(Stored::new(longer, Version::new(newest)).is_err());
        }
    }

    #[test]
    fn histories_of_other_versions_differ() {
        let once = |version| Versions::once(Version::new(version), b"v");
        assert_ne!(History::from(once(1)), History::from(once(2)));
    }
}
