//! Encoding the parts every message shares: node ids and signatures.

use std::collections::BTreeMap;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_crypto::{Principal, Signature, VerifyingKey};

/// Appends `node` as a `u64`.
pub(crate) fn put_node(out: &mut dyn Write, node: NodeId) -> io::Result<()> {
    out.write_all(&node.get().to_le_bytes())
}

/// Reads a node id written by [`put_node`].
pub(crate) fn read_node(reader: &mut Reader<'_>) -> Result<NodeId, DecodeError> {
    Ok(NodeId::new(reader.read()?))
}

/// Appends `signature` as `algorithm u8 | len u32 | bytes`.
pub(crate) fn put_signature(out: &mut dyn Write, signature: &Signature) -> io::Result<()> {
    signature.encode(out)
}

/// Reads a signature written by [`put_signature`].
pub(crate) fn read_signature(reader: &mut Reader<'_>) -> Result<Signature, DecodeError> {
    Signature::decode(reader)
}

/// Appends `key` as `algorithm u8 | len u32 | bytes`.
pub(crate) fn put_key(out: &mut dyn Write, key: &VerifyingKey) -> io::Result<()> {
    key.encode(out)
}

/// Reads a key written by [`put_key`].
pub(crate) fn read_key(reader: &mut Reader<'_>) -> Result<VerifyingKey, DecodeError> {
    VerifyingKey::decode(reader)
}

/// Appends `principal` as `len u32 | bytes`.
pub(crate) fn put_principal(out: &mut dyn Write, principal: Principal) -> io::Result<()> {
    put_bytes(out, principal.as_bytes())
}

/// Reads a principal written by [`put_principal`].
pub(crate) fn read_principal(reader: &mut Reader<'_>) -> Result<Principal, DecodeError> {
    Principal::from_bytes(reader.bytes()?).ok_or(DecodeError::Invalid)
}

/// Appends how many items follow, as a `u32`.
pub(crate) fn put_count(out: &mut dyn Write, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(|_| io::Error::other(TooMany(count)))?;
    out.write_all(&count.to_le_bytes())
}

/// Reads a count written by [`put_count`].
pub(crate) fn read_count(reader: &mut Reader<'_>) -> Result<u32, DecodeError> {
    reader.read()
}

/// A list too long for its `u32` count.
#[derive(Debug, thiserror::Error)]
#[error("{0} items are too many to encode")]
struct TooMany(usize);

/// Reads a count and as many entries, each past the one before.
pub(crate) fn read_ordered<K: Ord, V>(
    reader: &mut Reader<'_>,
    mut entry: impl FnMut(&mut Reader<'_>) -> Result<(K, V), DecodeError>,
) -> Result<BTreeMap<K, V>, DecodeError> {
    let mut entries = BTreeMap::new();
    for _ in 0..read_count(reader)? {
        let (key, value) = entry(reader)?;
        if entries
            .last_key_value()
            .is_some_and(|(last, _)| *last >= key)
        {
            return Err(DecodeError::Invalid);
        }
        let _none = entries.insert(key, value);
    }
    Ok(entries)
}
