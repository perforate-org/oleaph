//! Which namespaces' replicas sign the entries their logs hold, which the
//! operator sets for each crash fault tolerant namespace and may change
//! at any time.
//!
//! The meta shard records a namespace whose replicas sign, and only such
//! a one, under `signed/<id u32 BE>`, its value the tag of the key they
//! sign with ([`encode_signer`]): a namespace without a record, the
//! default among them, checksums each entry. Each node keeps the replicas
//! it holds as their namespace's record says.

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::NamespaceId;
use oleaph_wal::{Protection, Signer};

/// The prefix of every signing namespace's key.
pub(crate) const SIGNED: &[u8] = b"signed/";
/// The first key after every signing namespace's.
pub(crate) const SIGNED_END: &[u8] = b"signed0";

/// The tag of [`Protection::Checksum`].
const CHECKSUM: u8 = 0;
/// The tag of [`Signer::PostQuantum`]'s [`Protection::Signature`].
const POST_QUANTUM: u8 = 1;
/// The tag of [`Signer::Classical`]'s [`Protection::Signature`].
const CLASSICAL: u8 = 2;

/// The key of the record that `namespace`'s replicas sign.
pub(crate) fn key(namespace: NamespaceId) -> Vec<u8> {
    [SIGNED, &namespace.get().to_be_bytes()].concat()
}

/// The namespace whose record has the key `key`.
pub(crate) fn namespace(key: &[u8]) -> Result<NamespaceId, DecodeError> {
    let id = key.strip_prefix(SIGNED).ok_or(DecodeError::Invalid)?;
    let id: [u8; 4] = id.try_into().map_err(|_| DecodeError::Invalid)?;
    Ok(NamespaceId::new(u32::from_be_bytes(id)))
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

#[cfg(test)]
pub(crate) mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_shard::NamespaceId;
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
        fn a_key_names_its_namespace(id in any::<u32>()) {
            let namespace = NamespaceId::new(id);
            prop_assert_eq!(super::namespace(&super::key(namespace)), Ok(namespace));
        }
    }

    #[test]
    fn records_are_laid_out_as_documented() {
        assert_eq!(
            super::key(NamespaceId::new(2)),
            b"signed/\0\0\0\x02".to_vec()
        );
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
            assert_eq!(super::namespace(key), Err(DecodeError::Invalid), "bad key");
        }
    }
}
