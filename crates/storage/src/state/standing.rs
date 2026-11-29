//! Where a transaction across shards stands on one shard, as the shard
//! can show it to another.

use oleaph_codec::{DecodeError, Reader};

use crate::across::{Deadline, Primary};
use crate::two_phase::{Decided, OutlineDigest};
use crate::version::Version;

const PREPARED: u8 = 1;
const COMMITTED: u8 = 2;
const ABORTED: u8 = 3;

const NO_OUTLINE: u8 = 0;
const OUTLINE: u8 = 1;

/// Where a transaction across shards stands on a shard: where it is
/// decided, its deadline, and how far it came here.
///
/// The primary and the outline say which transaction it is: a part
/// prepared to be decided at another primary, or with another outline, is
/// not a part of this one, whatever its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    primary: Primary,
    deadline: Deadline,
    stage: Stage,
}

/// How far a transaction across shards came on a shard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stage {
    /// Its part here is prepared with this outline, and not decided yet.
    Prepared(OutlineDigest),
    /// It was decided here. The outline is the one its part here was
    /// prepared with; none when it was decided with no part prepared.
    Decided {
        /// The outline its part was prepared with, if it had one here.
        outline: Option<OutlineDigest>,
        /// How it was decided.
        decided: Decided,
    },
}

impl Standing {
    /// A transaction decided at `primary`, with `deadline`, at `stage`.
    #[must_use]
    pub const fn new(primary: Primary, deadline: Deadline, stage: Stage) -> Self {
        Self {
            primary,
            deadline,
            stage,
        }
    }

    /// Where it is decided.
    #[must_use]
    pub const fn primary(&self) -> &Primary {
        &self.primary
    }

    /// Its deadline.
    #[must_use]
    pub const fn deadline(&self) -> Deadline {
        self.deadline
    }

    /// How far it came.
    #[must_use]
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// Appends `primary | deadline u64 | stage`, the primary as
    /// [`Primary`] encodes it; a stage is tag 1 prepared and its outline,
    /// 2 committed and its version `u64`, 3 aborted, either decision then
    /// tag 0 without an outline or 1 with one. An outline is 32 bytes.
    ///
    /// # Errors
    ///
    /// When the primary key is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.primary.encode(out)?;
        self.deadline.encode(out);
        self.stage.encode(out);
        Ok(())
    }

    /// Reads a standing written by [`Standing::encode`].
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let primary = Primary::decode(reader)?;
        let deadline = Deadline::decode(reader)?;
        Ok(Self::new(primary, deadline, Stage::decode(reader)?))
    }
}

impl Stage {
    /// Appends the stage as [`Standing::encode`] says.
    fn encode(self, out: &mut Vec<u8>) {
        let outline = match self {
            Self::Prepared(outline) => {
                out.push(PREPARED);
                out.extend_from_slice(outline.as_bytes());
                return;
            }
            Self::Decided {
                outline,
                decided: Decided::Committed(version),
            } => {
                out.push(COMMITTED);
                out.extend_from_slice(&version.get().to_le_bytes());
                outline
            }
            Self::Decided {
                outline,
                decided: Decided::Aborted,
            } => {
                out.push(ABORTED);
                outline
            }
        };
        match outline {
            Some(outline) => {
                out.push(OUTLINE);
                out.extend_from_slice(outline.as_bytes());
            }
            None => out.push(NO_OUTLINE),
        }
    }

    /// Reads a stage written by [`Stage::encode`].
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let decided = match reader.read::<u8>()? {
            PREPARED => return Ok(Self::Prepared(OutlineDigest::new(reader.read()?))),
            COMMITTED => Decided::Committed(Version::new(reader.read()?)),
            ABORTED => Decided::Aborted,
            other => return Err(DecodeError::Tag(other)),
        };
        let outline = match reader.read::<u8>()? {
            NO_OUTLINE => None,
            OUTLINE => Some(OutlineDigest::new(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::Decided { outline, decided })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use proptest::prelude::*;

    use super::{Stage, Standing};
    use crate::across::{Deadline, Primary};
    use crate::span::NamespaceId;
    use crate::two_phase::{Decided, OutlineDigest};
    use crate::version::Version;

    fn decode(encoded: &[u8]) -> Result<Standing, DecodeError> {
        let mut reader = Reader::new(encoded);
        let standing = Standing::decode(&mut reader)?;
        reader.finish()?;
        Ok(standing)
    }

    fn stage() -> impl Strategy<Value = Stage> {
        let outline = || any::<[u8; 32]>().prop_map(OutlineDigest::new);
        let decided = prop_oneof![
            any::<u64>().prop_map(|version| Decided::Committed(Version::new(version))),
            Just(Decided::Aborted),
        ];
        prop_oneof![
            outline().prop_map(Stage::Prepared),
            (proptest::option::of(outline()), decided)
                .prop_map(|(outline, decided)| Stage::Decided { outline, decided }),
        ]
    }

    #[test]
    fn a_standing_shows_what_it_was_made_of() {
        let primary = Primary::new(NamespaceId::new(2), "p");
        let stage = Stage::Prepared(OutlineDigest::new([1; 32]));
        let standing = Standing::new(primary.clone(), Deadline::new(7), stage);
        assert_eq!(standing.primary(), &primary);
        assert_eq!(standing.deadline(), Deadline::new(7));
        assert_eq!(standing.stage(), stage);
    }

    #[test]
    fn only_known_stages_decode() {
        let mut encoded = Vec::new();
        let standing = Standing::new(
            Primary::new(NamespaceId::DEFAULT, "p"),
            Deadline::new(1),
            Stage::Decided {
                outline: None,
                decided: Decided::Aborted,
            },
        );
        standing.encode(&mut encoded).unwrap();
        let mut stage = encoded.clone();
        let at = stage.len() - 2;
        stage[at] = 4;
        assert_eq!(decode(&stage), Err(DecodeError::Tag(4)), "a stage");
        let mut outline = encoded;
        let last = outline.len() - 1;
        outline[last] = 2;
        assert_eq!(decode(&outline), Err(DecodeError::Tag(2)), "an outline");
    }

    proptest! {
        #[test]
        fn standings_roundtrip(
            namespace in any::<u32>(),
            key in proptest::collection::vec(any::<u8>(), 0..8),
            deadline in any::<u64>(),
            stage in stage(),
        ) {
            let primary = Primary::new(NamespaceId::new(namespace), key);
            let standing = Standing::new(primary, Deadline::new(deadline), stage);
            let mut encoded = Vec::new();
            standing.encode(&mut encoded).unwrap();
            prop_assert_eq!(decode(&encoded), Ok(standing));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::Stage;
    use oleaph_codec::Reader;

    /// Decoding a stage never panics, and a decoded stage encodes back to
    /// exactly the bytes it was read from. The bytes are enough for any
    /// decision without an outline: an outline is 32 more bytes read
    /// alike, which proptest covers, and more bytes run the solver out of
    /// memory. The primary and the deadline decode as a decision's do.
    #[kani::proof]
    #[kani::unwind(12)]
    fn stages_decode_totally_and_roundtrip() {
        let buf: [u8; 10] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let mut reader = Reader::new(&buf[..len]);
        if let Ok(decoded) = Stage::decode(&mut reader) {
            let read = len - reader.rest().len();
            let mut out = Vec::new();
            decoded.encode(&mut out);
            assert_eq!(out.as_slice(), &buf[..read], "roundtrip");
        }
    }
}
