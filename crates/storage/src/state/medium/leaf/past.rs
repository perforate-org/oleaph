//! What a proof shows of a key at a version before its newest.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::{Digest, Invalid, Witness};

use super::Older;
use super::older::Seeing;
use super::row::{content, wrote};
use crate::state::Version;
use crate::state::medium::versions::Row;

/// The one version of a key that a read at an earlier version sees, or that
/// there is none, shown in the tree over the versions before the newest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Past {
    /// The version read and its content: none for a key not written by then.
    read: Option<(Version, Vec<u8>)>,
    /// That the tree has it, and no other between it and the version read
    /// at: or, for none, no other up to that.
    witness: Witness,
}

/// Why a leaf and what is shown beside it do not say what a key held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unshown {
    /// The witness does not check.
    #[error("the witness of an older version does not check: {0:?}")]
    Witness(Invalid),
    /// What is shown is not the version read, or not what it wrote.
    #[error("the version read is not shown")]
    Content,
}

impl Past {
    /// That a read at `at` sees `read` of a key whose versions before the
    /// newest are `older`.
    pub(in crate::state::medium) fn of(read: Option<Row<'_>>, older: &Older, at: Version) -> Self {
        let read = read.map(|(version, value)| (version, content(value.as_deref())));
        let seeing = Seeing::of(read.as_ref().map(|(version, _)| *version), at);
        Self {
            witness: older.witness(&seeing),
            read,
        }
    }

    /// The value a read at `at` sees, if any, of a key whose versions before
    /// the newest have the root `root`.
    pub(super) fn at(&self, root: Digest, at: Version) -> Result<Option<&[u8]>, Unshown> {
        let seeing = Seeing::of(self.read.as_ref().map(|(version, _)| *version), at);
        let shown = self.witness.verify(root, seeing.range());
        let shown = shown.map_err(Unshown::Witness)?;
        match (&self.read, shown.as_slice()) {
            (None, []) => Ok(None),
            (Some((_, content)), [(first, digest)])
                if seeing.starts_with(first) && Digest::of(content) == *digest =>
            {
                wrote(content).map_err(|_| Unshown::Content)
            }
            (None | Some(_), _) => Err(Unshown::Content),
        }
    }

    /// Writes `0`, or `1`, the version, `u64`, and its content, length
    /// prefixed, then the witness.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        match &self.read {
            None => out.write_all(&[0])?,
            Some((version, content)) => {
                out.write_all(&[1])?;
                out.write_all(&version.get().to_le_bytes())?;
                put_bytes(out, content)?;
            }
        }
        self.witness.encode(out)
    }

    /// Reads what [`Past::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it ends early, or a tag is unknown.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let read = match reader.read::<u8>()? {
            0 => None,
            1 => Some((Version::new(reader.read()?), reader.bytes()?.to_vec())),
            other => return Err(DecodeError::Tag(other)),
        };
        let witness = Witness::decode(reader)?;
        Ok(Self { read, witness })
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::{Past, Seeing, Unshown};
    use crate::state::{History, Older, Versions};
    use crate::version::Version;

    /// `values` written at versions 10, 20, 30 and so on.
    fn tens(values: &[&str]) -> Versions {
        let mut versions = Versions::default();
        for (value, at) in values.iter().zip((10..).step_by(10)) {
            versions.write(Version::new(at), Some(value.as_bytes().into()));
        }
        versions
    }

    /// What shows a read at `at` of `history`.
    fn shown(history: &History<'_>, older: &Older, at: Version) -> Past {
        Past::of(history.until(at).map(|(read, _)| read), older, at)
    }

    /// The ways to show another version than the one read.
    #[test]
    fn a_forged_past_shows_nothing() {
        let versions = tens(&["a", "b", "c", "d"]);
        let history = History::from(&versions);
        let mut older = Older::then(None, &[], history.rows().1).into_owned();
        let leaf = history.leaf(&mut older);
        let at = Version::new(25);
        let past = |of| shown(&history, &older, Version::new(of));
        assert_eq!(leaf.at(at, Some(&past(25))), Ok(Some(&b"b"[..])));
        assert_eq!(
            leaf.at(at, None),
            Err(Unshown::Content),
            "nothing beside it"
        );
        let refused = |forged: &Past| leaf.at(at, Some(forged)).is_err();
        assert!(
            refused(&past(15)),
            "the one before, whose witness hides `b`"
        );
        assert!(refused(&past(5)), "none, with a narrower range");
        let mut forged = past(25);
        forged.read = past(15).read;
        assert!(refused(&forged), "the one before, which two are after");
        forged.read = None;
        assert!(refused(&forged), "none, though there are some");
        forged = past(25);
        forged.read = Some((Version::new(24), forged.read.unwrap().1));
        assert!(refused(&forged), "another version");
        forged.read = Some((Version::new(15), forged.read.unwrap().1));
        forged.witness = older.witness(&Seeing::of(Some(Version::new(15)), at));
        assert!(refused(&forged), "another, and what it would see");
        forged = past(25);
        forged.read = Some((Version::new(20), b"\x01x".to_vec()));
        assert!(refused(&forged), "another value");
        let others = tens(&["a", "x", "c", "d"]);
        let others = History::from(&others);
        let of_another = shown(&others, &Older::then(None, &[], others.rows().1), at);
        assert!(refused(&of_another), "that of another key");
    }

    #[test]
    fn older_versions_known_as_they_are_are_not_copied() {
        let (few, all) = (tens(&["a", "b", "c"]), tens(&["a", "b", "c", "d"]));
        let (few, all) = (History::from(&few), History::from(&all));
        let known = Older::then(None, &[], few.rows().1).into_owned();
        let then = |of: &History<'_>| {
            let older = Older::then(Some(&known), &[], of.rows().1);
            matches!(older, Cow::Borrowed(_))
        };
        assert!(then(&few), "the same");
        assert!(!then(&all), "one more");
    }
}
