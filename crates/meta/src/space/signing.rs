//! Which spaces' replicas sign the entries their logs hold, which the
//! operator sets for each crash fault tolerant space and may change
//! at any time.
//!
//! The meta shard records a space whose replicas sign, and only such
//! a one, under `signed/<id u32 BE>`, its value the tag of the key they
//! sign with ([`encode_signer`]): a space without a record, the
//! default among them, checksums each entry. Each node keeps the replicas
//! it holds as their space's record says.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_shard::SpaceId;
use oleaph_wal::{Protection, Signer};

use super::{Space, SpaceName};

/// The prefix of every signing space's key.
pub(crate) const SIGNED: &[u8] = b"signed/";
/// The first key after every signing space's.
pub(crate) const SIGNED_END: &[u8] = b"signed0";

/// The tag of [`Protection::Checksum`].
const CHECKSUM: u8 = 0;
/// The tag of [`Signer::PostQuantum`]'s [`Protection::Signature`].
const POST_QUANTUM: u8 = 1;
/// The tag of [`Signer::Classical`]'s [`Protection::Signature`].
const CLASSICAL: u8 = 2;

/// The key of the record that `space`'s replicas sign.
pub(crate) fn key(space: SpaceId) -> Vec<u8> {
    [SIGNED, &space.get().to_be_bytes()].concat()
}

/// The space whose record has the key `key`.
pub(crate) fn space(key: &[u8]) -> Result<SpaceId, DecodeError> {
    let id = key.strip_prefix(SIGNED).ok_or(DecodeError::Invalid)?;
    let id: [u8; 4] = id.try_into().map_err(|_| DecodeError::Invalid)?;
    Ok(SpaceId::new(u32::from_be_bytes(id)))
}

/// Writes `0` for [`Protection::Checksum`], and for
/// [`Protection::Signature`] what [`encode_signer`] writes.
pub(crate) fn encode(protection: Protection, out: &mut Vec<u8>) {
    match protection {
        Protection::Signature(signer) => encode_signer(signer, out),
        Protection::Checksum | _ => out.push(CHECKSUM),
    }
}

/// Writes `1` for [`Signer::PostQuantum`], `2` for [`Signer::Classical`].
pub(crate) fn encode_signer(signer: Signer, out: &mut Vec<u8>) {
    out.push(match signer {
        Signer::Classical => CLASSICAL,
        Signer::PostQuantum | _ => POST_QUANTUM,
    });
}

/// Reads what [`encode`] wrote off the front of `reader`.
pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Protection, DecodeError> {
    match reader.read::<u8>()? {
        CHECKSUM => Ok(Protection::Checksum),
        POST_QUANTUM => Ok(Protection::Signature(Signer::PostQuantum)),
        CLASSICAL => Ok(Protection::Signature(Signer::Classical)),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Reads what [`encode_signer`] wrote off the front of `reader`.
pub(crate) fn decode_signer(reader: &mut Reader<'_>) -> Result<Signer, DecodeError> {
    match decode(reader)? {
        Protection::Signature(signer) => Ok(signer),
        Protection::Checksum | _ => Err(DecodeError::Tag(CHECKSUM)),
    }
}

/// What [`protect`](crate::protect) did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Protecting {
    /// The space's replicas protect their logs so from now on, as
    /// each node learns of it.
    Protected(Space, Protection),
    /// A Byzantine fault tolerant space's members always sign what
    /// they vote for. Nothing changed.
    Unprotected(Space),
    /// There is no space of this name. Nothing changed.
    Unknown(SpaceName),
}

const PROTECTED: u8 = 1;
const UNPROTECTED: u8 = 2;
const UNKNOWN: u8 = 3;

impl Protecting {
    /// Appends
    ///
    /// ```text
    /// 1 protected bytes(space) protection | 2 unprotected bytes(space)
    /// 3 unknown bytes(name)
    /// ```
    ///
    /// # Errors
    ///
    /// When it is too long for its length to be written.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Protected(space, protection) => {
                out.push(PROTECTED);
                space.put(out)?;
                encode(*protection, out);
                Ok(())
            }
            Self::Unprotected(space) => {
                out.push(UNPROTECTED);
                space.put(out)
            }
            Self::Unknown(name) => {
                out.push(UNKNOWN);
                put_bytes(out, name.as_str().as_bytes())
            }
        }
    }

    /// Reads what [`Protecting::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            PROTECTED => {
                let space = Space::decode(reader.bytes()?)?;
                Self::Protected(space, decode(reader)?)
            }
            UNPROTECTED => Self::Unprotected(Space::decode(reader.bytes()?)?),
            UNKNOWN => Self::Unknown(SpaceName::from_bytes(reader.bytes()?)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_shard::SpaceId;
    use oleaph_wal::{Protection, Signer};
    use proptest::prelude::*;

    pub(crate) fn protections() -> impl Strategy<Value = Protection> {
        prop_oneof![
            Just(Protection::Checksum),
            Just(Protection::Signature(Signer::PostQuantum)),
            Just(Protection::Signature(Signer::Classical)),
        ]
    }

    proptest! {
        #[test]
        fn a_protection_reads_back(protection in protections()) {
            let mut encoded = Vec::new();
            super::encode(protection, &mut encoded);
            let mut reader = Reader::new(&encoded);
            prop_assert_eq!(super::decode(&mut reader), Ok(protection));
            prop_assert_eq!(reader.finish(), Ok(()));
        }

        #[test]
        fn a_key_names_its_space(id in any::<u32>()) {
            let space = SpaceId::new(id);
            prop_assert_eq!(super::space(&super::key(space)), Ok(space));
        }
    }

    #[test]
    fn records_are_laid_out_as_documented() {
        assert_eq!(super::key(SpaceId::new(2)), b"signed/\0\0\0\x02".to_vec());
        let mut encoded = Vec::new();
        super::encode(Protection::Checksum, &mut encoded);
        super::encode(Protection::Signature(Signer::PostQuantum), &mut encoded);
        super::encode(Protection::Signature(Signer::Classical), &mut encoded);
        assert_eq!(encoded, [0, 1, 2], "tags");
        assert_eq!(
            super::decode(&mut Reader::new(&[3])),
            Err(DecodeError::Tag(3)),
            "other tags"
        );
        assert_eq!(
            super::decode_signer(&mut Reader::new(&[0])),
            Err(DecodeError::Tag(0)),
            "a checksum is no signer"
        );
        for key in [&b"signed/\0\0\x02"[..], b"signeD/\0\0\0\x02"] {
            assert_eq!(super::space(key), Err(DecodeError::Invalid), "bad key");
        }
    }
}
