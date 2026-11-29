//! Encoding the parts every message shares: node ids, views, block ids and
//! signatures.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::NodeId;
use oleaph_crypto::ic::CanisterKey;
use oleaph_crypto::{
    Algorithm, CanisterRoot, Chain, Delegation, Root, Signature, SignedDelegation, VerifyingKey,
};

use crate::view::View;

/// Appends `node` as a `u64`.
pub(crate) fn put_node(out: &mut dyn Write, node: NodeId) -> io::Result<()> {
    out.write_all(&node.get().to_le_bytes())
}

/// Reads a node id written by [`put_node`].
pub(crate) fn read_node(reader: &mut Reader<'_>) -> Result<NodeId, DecodeError> {
    Ok(NodeId::new(reader.read()?))
}

/// Appends `view` as a `u64`.
pub(crate) fn put_view(out: &mut dyn Write, view: View) -> io::Result<()> {
    out.write_all(&view.get().to_le_bytes())
}

/// Reads a view written by [`put_view`].
pub(crate) fn read_view(reader: &mut Reader<'_>) -> Result<View, DecodeError> {
    Ok(View::new(reader.read()?))
}

/// Appends `signature` as `algorithm u8 | len u32 | bytes`.
pub(crate) fn put_signature(out: &mut dyn Write, signature: &Signature) -> io::Result<()> {
    out.write_all(&[signature.algorithm().id()])?;
    put_bytes(out, signature.as_bytes())
}

/// Reads a signature written by [`put_signature`].
pub(crate) fn read_signature(reader: &mut Reader<'_>) -> Result<Signature, DecodeError> {
    let id = reader.read::<u8>()?;
    let algorithm = Algorithm::from_id(id).ok_or(DecodeError::Tag(id))?;
    Signature::from_parts(algorithm, reader.bytes()?).ok_or(DecodeError::Invalid)
}

/// Appends `key` as `algorithm u8 | len u32 | bytes`.
pub(crate) fn put_key(out: &mut dyn Write, key: &VerifyingKey) -> io::Result<()> {
    out.write_all(&[key.algorithm().id()])?;
    put_bytes(out, key.as_bytes())
}

/// Reads a key written by [`put_key`].
pub(crate) fn read_key(reader: &mut Reader<'_>) -> Result<VerifyingKey, DecodeError> {
    let id = reader.read::<u8>()?;
    let algorithm = Algorithm::from_id(id).ok_or(DecodeError::Tag(id))?;
    VerifyingKey::from_parts(algorithm, reader.bytes()?).ok_or(DecodeError::Invalid)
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

/// Appends `commands`: their count, then each with its length.
pub(crate) fn put_commands(out: &mut dyn Write, commands: &[Vec<u8>]) -> io::Result<()> {
    put_count(out, commands.len())?;
    commands
        .iter()
        .try_for_each(|command| put_bytes(out, command))
}

/// Reads commands written by [`put_commands`].
pub(crate) fn read_commands(reader: &mut Reader<'_>) -> Result<Vec<Vec<u8>>, DecodeError> {
    let count = read_count(reader)?;
    let mut commands = Vec::new();
    for _ in 0..count {
        commands.push(reader.bytes()?.to_vec());
    }
    Ok(commands)
}

/// The tag of a chain that starts at a key.
const ROOT_KEY: u8 = 0;

/// The tag of a chain that starts at a canister's key.
const ROOT_CANISTER: u8 = 1;

/// Appends `chain`: a tag, then the root (a key, or a canister's key in
/// DER, its delegation and the canister's signature), then the count of
/// the other delegations and each one, as [`put_delegation`] writes it.
pub(crate) fn put_chain(out: &mut dyn Write, chain: &Chain) -> io::Result<()> {
    match chain.root() {
        Root::Key(key) => {
            out.write_all(&[ROOT_KEY])?;
            put_key(out, key)?;
        }
        Root::Canister(root) => {
            out.write_all(&[ROOT_CANISTER])?;
            put_bytes(out, &root.key().to_der())?;
            put_delegation(out, root.delegation())?;
            put_bytes(out, root.signature())?;
        }
        _ => return Err(io::Error::other(UnknownRoot)),
    }
    put_count(out, chain.delegations().len())?;
    chain.delegations().iter().try_for_each(|signed| {
        put_delegation(out, signed.delegation())?;
        put_signature(out, signed.signature())
    })
}

/// Reads a chain written by [`put_chain`], of at most
/// [`Chain::MAX_DELEGATIONS`] delegations.
pub(crate) fn read_chain(reader: &mut Reader<'_>) -> Result<Chain, DecodeError> {
    let tag = reader.read::<u8>()?;
    let root = match tag {
        ROOT_KEY => Root::Key(read_key(reader)?),
        ROOT_CANISTER => {
            let key = CanisterKey::from_der(reader.bytes()?).ok_or(DecodeError::Invalid)?;
            let delegation = read_delegation(reader)?;
            let signature = reader.bytes()?.to_vec();
            Root::Canister(CanisterRoot::new(key, delegation, signature))
        }
        _ => return Err(DecodeError::Tag(tag)),
    };
    let count = usize::try_from(read_count(reader)?).map_err(|_| DecodeError::Invalid)?;
    if count > Chain::MAX_DELEGATIONS {
        return Err(DecodeError::Invalid);
    }
    let mut delegations = Vec::with_capacity(count);
    for _ in 0..count {
        let delegation = read_delegation(reader)?;
        delegations.push(SignedDelegation::new(delegation, read_signature(reader)?));
    }
    Ok(Chain::from_root(root, delegations))
}

/// Appends `delegation`: its key, then its end as a `u64`.
fn put_delegation(out: &mut dyn Write, delegation: &Delegation) -> io::Result<()> {
    put_key(out, delegation.key())?;
    out.write_all(&delegation.expiration().to_le_bytes())
}

/// Reads a delegation written by [`put_delegation`].
fn read_delegation(reader: &mut Reader<'_>) -> Result<Delegation, DecodeError> {
    let key = read_key(reader)?;
    Ok(Delegation::new(key, reader.read()?))
}

/// A chain's root of a kind this build does not encode.
#[derive(Debug, thiserror::Error)]
#[error("a chain's root of a kind this build does not encode")]
struct UnknownRoot;

/// A list too long for its `u32` count.
#[derive(Debug, thiserror::Error)]
#[error("{0} items are too many to encode")]
struct TooMany(usize);
