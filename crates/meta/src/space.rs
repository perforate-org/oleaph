//! Spaces as the meta shard records them: each one's id, name and
//! consensus.

use std::fmt;
use std::io::{self, Write};
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_shard::SpaceId;

pub(crate) mod durability;
pub(crate) mod mix;
pub(crate) mod signing;
#[cfg(feature = "bft")]
pub mod tenants;
pub(crate) use oleaph_storage::is_label;

/// The name of [`SpaceId::DEFAULT`].
const DEFAULT_NAME: &str = "default";

/// The name a space goes by: 1 to 63 lowercase ASCII letters, digits
/// and hyphens, starting with a letter and not ending with a hyphen, as a
/// DNS label is. No two spaces share a name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpaceName(String);

/// A name that is not a [`SpaceName`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "a space name is 1 to 63 lowercase letters, digits and hyphens, \
     starting with a letter and not ending with a hyphen"
)]
pub struct BadName;

impl SpaceName {
    /// The name of [`SpaceId::DEFAULT`]: `default`.
    #[must_use]
    pub fn default_name() -> Self {
        Self(DEFAULT_NAME.to_owned())
    }

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The name `bytes` spell, read off the wire.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        Self::check(bytes).map_err(|BadName| DecodeError::Invalid)?;
        let name = String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::Invalid)?;
        Ok(Self(name))
    }

    /// Checks `bytes` against the rule [`SpaceName`] states.
    fn check(bytes: &[u8]) -> Result<(), BadName> {
        if is_label(bytes) {
            Ok(())
        } else {
            Err(BadName)
        }
    }
}

impl FromStr for SpaceName {
    type Err = BadName;

    fn from_str(name: &str) -> Result<Self, BadName> {
        Self::check(name.as_bytes())?;
        Ok(Self(name.to_owned()))
    }
}

impl fmt::Display for SpaceName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How a space's shards agree on what they hold, chosen when it is
/// made and kept for as long as it exists.
///
/// The names are those of the faults a space survives, not of the
/// algorithms that survive them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Assurance {
    /// Crash fault tolerant, for speed: every shard is a Raft group whose
    /// replicas one operator runs, and which survives fewer than half of
    /// them stopping, but trusts them all.
    Cft,
    /// Byzantine fault tolerant, for trust: every shard is a committee of
    /// replicas that as many operators run, ordering commands on a DAG of
    /// blocks, which survives fewer than a third of them lying.
    Bft,
}

/// The tag of [`Assurance::Cft`].
const CFT: u8 = 1;

/// The tag of [`Assurance::Bft`].
const BFT: u8 = 2;

impl Assurance {
    /// Writes the assurance as one byte, its tag.
    pub(crate) fn encode(self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let tag = match self {
            Self::Cft => CFT,
            Self::Bft => BFT,
        };
        out.write_all(&[tag])
    }

    /// Reads an assurance written by [`Assurance::encode`] off the front
    /// of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            CFT => Ok(Self::Cft),
            BFT => Ok(Self::Bft),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// An assurance that is neither `cft` nor `bft`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error("the assurance is `cft` or `bft`")]
pub struct BadAssurance;

impl FromStr for Assurance {
    type Err = BadAssurance;

    fn from_str(name: &str) -> Result<Self, BadAssurance> {
        match name {
            "cft" => Ok(Self::Cft),
            "bft" => Ok(Self::Bft),
            _ => Err(BadAssurance),
        }
    }
}

impl fmt::Display for Assurance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Cft => "cft",
            Self::Bft => "bft",
        })
    }
}

/// A space as the registry records it under its name: its id and its
/// assurance. The name is the registry's key for it, not part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    id: SpaceId,
    assurance: Assurance,
}

impl Space {
    /// The space `id`, kept as `assurance` says.
    #[must_use]
    pub const fn new(id: SpaceId, assurance: Assurance) -> Self {
        Self { id, assurance }
    }

    /// The space a cluster is founded with, called `default`:
    /// [`SpaceId::DEFAULT`], crash fault tolerant like the meta shard.
    #[must_use]
    pub const fn founding() -> Self {
        Self::new(SpaceId::DEFAULT, Assurance::Cft)
    }

    /// Its id.
    #[must_use]
    pub const fn id(&self) -> SpaceId {
        self.id
    }

    /// Its assurance.
    #[must_use]
    pub const fn assurance(&self) -> Assurance {
        self.assurance
    }

    /// Writes the space as `id u32 | assurance u8`.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.id.get().to_le_bytes())?;
        self.assurance.encode(out)
    }

    /// Appends `bytes(space)`.
    pub(crate) fn put(self, out: &mut Vec<u8>) -> io::Result<()> {
        let mut encoded = Vec::new();
        self.encode(&mut encoded)?;
        put_bytes(out, &encoded)
    }

    /// Decodes what [`Space::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` is not one whole space.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let id = SpaceId::new(reader.read()?);
        let assurance = Assurance::decode(&mut reader)?;
        reader.finish()?;
        Ok(Self::new(id, assurance))
    }
}

/// `sp2 cft`: the id and the assurance.
impl fmt::Display for Space {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.id, self.assurance)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use oleaph_codec::DecodeError;
    use oleaph_shard::SpaceId;
    use proptest::prelude::*;

    use super::{Assurance, BadAssurance, BadName, Space, SpaceName};

    pub(crate) fn names() -> impl Strategy<Value = SpaceName> {
        "[a-z]([a-z0-9-]{0,61}[a-z0-9])?".prop_map(|name| name.parse().unwrap())
    }

    pub(crate) fn assurances() -> impl Strategy<Value = Assurance> {
        prop_oneof![Just(Assurance::Cft), Just(Assurance::Bft)]
    }

    pub(crate) fn spaces() -> impl Strategy<Value = Space> {
        (any::<u32>(), assurances())
            .prop_map(|(id, assurance)| Space::new(SpaceId::new(id), assurance))
    }

    //= docs/cluster.md#spaces
    //# A name is 1 to 63 lowercase letters, digits and `-`. It starts with a
    //# letter and does not end with `-`.
    #[test]
    fn names_follow_the_rule() {
        for good in ["a", "payments", "eu-west-1", "a1", &"a".repeat(63)] {
            assert!(good.parse::<SpaceName>().is_ok(), "{good}");
        }
        for bad in [
            "",
            "1a",
            "-a",
            "a-",
            "Payments",
            "a_b",
            "a.b",
            "ä",
            &"a".repeat(64),
        ] {
            assert_eq!(bad.parse::<SpaceName>(), Err(BadName), "{bad:?}");
        }
        let name: SpaceName = "payments".parse().unwrap();
        assert_eq!(name.to_string(), "payments", "display");
        assert_eq!(name.as_str(), "payments", "as text");
        assert_eq!(SpaceName::default_name().as_str(), "default", "default");
    }

    #[test]
    fn assurances_read_and_show() {
        for assurance in [Assurance::Cft, Assurance::Bft] {
            let name = assurance.to_string();
            assert_eq!(name.parse(), Ok(assurance), "{name}");
        }
        assert_eq!(Assurance::Cft.to_string(), "cft", "cft");
        assert_eq!(Assurance::Bft.to_string(), "bft", "bft");
        for algorithm in ["raft", "hotstuff", "CFT", ""] {
            assert_eq!(
                algorithm.parse::<Assurance>(),
                Err(BadAssurance),
                "{algorithm}"
            );
        }
    }

    #[test]
    fn the_founding_space_is_the_default() {
        let founding = Space::founding();
        assert_eq!(founding.id(), SpaceId::DEFAULT, "id");
        assert_eq!(founding.assurance(), Assurance::Cft, "assurance");
        assert_eq!(founding.to_string(), "sp0 cft", "display");
    }

    #[test]
    fn damaged_spaces_are_rejected() {
        let mut out = Vec::new();
        Space::founding().encode(&mut out).unwrap();
        let mut tagged = out.clone();
        tagged[4] = 9;
        assert_eq!(
            Space::decode(&tagged),
            Err(DecodeError::Tag(9)),
            "unknown assurance"
        );
        assert_eq!(
            SpaceName::from_bytes(b"a-"),
            Err(DecodeError::Invalid),
            "a bad name"
        );
        assert_eq!(
            SpaceName::from_bytes(&[0xFF]),
            Err(DecodeError::Invalid),
            "not a name"
        );
        assert_eq!(
            SpaceName::from_bytes(b"ok"),
            Ok("ok".parse().unwrap()),
            "a name"
        );
        let longer = [out.as_slice(), &[0]].concat();
        assert_eq!(
            Space::decode(&longer),
            Err(DecodeError::Trailing),
            "trailing"
        );
    }

    proptest! {
        #[test]
        fn spaces_roundtrip(space in spaces()) {
            let mut out = Vec::new();
            space.encode(&mut out).unwrap();
            prop_assert_eq!(Space::decode(&out), Ok(space));
            for cut in 0..out.len() {
                let (head, _) = out.split_at(cut);
                prop_assert!(Space::decode(head).is_err(), "cut at {}", cut);
            }
        }

        #[test]
        fn names_parse_as_checked(name in "[a-z0-9_-]{0,65}") {
            let parsed = name.parse::<SpaceName>();
            let fits = !name.is_empty()
                && name.len() <= 63
                && name.starts_with(|c: char| c.is_ascii_lowercase())
                && !name.ends_with('-')
                && !name.contains('_');
            prop_assert_eq!(parsed.is_ok(), fits);
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::{Space, SpaceName};

    /// Decoding a space never panics, and a decoded space encodes
    /// back to exactly the bytes it was read from.
    #[kani::proof]
    fn spaces_decode_totally_and_roundtrip() {
        let buf: [u8; 6] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let bytes = &buf[..len];
        if let Ok(decoded) = Space::decode(bytes) {
            let mut out = Vec::new();
            assert!(decoded.encode(&mut out).is_ok(), "into memory");
            assert_eq!(out.as_slice(), bytes, "roundtrip");
        }
    }

    /// Checking a name read off the wire never panics, and a name it
    /// accepts is ASCII, so [`SpaceName::from_bytes`] always spells it
    /// as text. The check is proved alone: proving the UTF-8 conversion
    /// over symbolic bytes as well costs more than CI allows.
    #[kani::proof]
    #[kani::unwind(6)]
    fn names_check_totally() {
        let buf: [u8; 4] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let bytes = &buf[..len];
        if SpaceName::check(bytes).is_ok() {
            assert!(!bytes.is_empty(), "not empty");
            assert!(bytes.is_ascii(), "ASCII, so UTF-8");
        }
    }
}
