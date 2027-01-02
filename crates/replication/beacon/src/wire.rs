//! What the encodings here share.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use crate::hand::Place;
use crate::tree::Root;

/// Writes how many items follow, `u32`.
pub(crate) fn put_count(out: &mut dyn Write, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())
}

/// Reads what [`put_count`] wrote.
pub(crate) fn read_count(reader: &mut Reader<'_>) -> Result<usize, DecodeError> {
    usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)
}

pub(crate) fn put_node(out: &mut dyn Write, node: NodeId) -> io::Result<()> {
    out.write_all(&node.get().to_le_bytes())
}

pub(crate) fn read_node(reader: &mut Reader<'_>) -> Result<NodeId, DecodeError> {
    reader.read().map(NodeId::new)
}

/// Writes a deal and a place of it: the root, then the place, `u16`.
pub(crate) fn put_place(out: &mut dyn Write, (root, place): (Root, Place)) -> io::Result<()> {
    out.write_all(root.as_bytes())?;
    out.write_all(&place.get().to_le_bytes())
}

/// Reads what [`put_place`] wrote.
pub(crate) fn read_place(reader: &mut Reader<'_>) -> Result<(Root, Place), DecodeError> {
    let root = Root::decode(reader)?;
    let place = Place::new(reader.read()?).ok_or(DecodeError::Invalid)?;
    Ok((root, place))
}
