//! What a snapshot holds: what a replica keeps with its state, and the
//! state.
//!
//! ```text
//! state = chunks u32 (length u32 chunk)*
//!         a shard's state as `oleaph_shard::ShardState::chunks_after` cuts it
//! ```

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_shard::{ShardState, ShardStateOn};
use oleaph_storage::Keys;

/// What a snapshot says of the state it holds, written before the state:
/// where in the log the state is, and what else a replica keeps with it.
pub(crate) trait Meta: Sized {
    /// Appends its encoding to `out`.
    fn put(&self, out: &mut Vec<u8>);

    /// Reads what [`Meta::put`] wrote.
    ///
    /// # Errors
    ///
    /// When `reader` holds no such meta.
    fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

/// All the chunks of `state`, from its head, as
/// [`ShardState::chunks_after`] cuts them: what [`put_state`] encodes,
/// which counts them first.
///
/// # Errors
///
/// When a key, a value or a lock is too long for its prefix, or the
/// medium fails.
pub(crate) fn cut<M: Keys>(state: &ShardStateOn<M>) -> io::Result<Vec<Vec<u8>>> {
    state
        .chunks_after(None)
        .map(|chunk| chunk.map(|(bytes, _)| bytes))
        .collect()
}

/// Encodes a shard's state in its chunks, as [`cut`] cuts it.
///
/// # Errors
///
/// When `out` fails or a chunk is longer than `u32::MAX`.
pub(crate) fn put_state(out: &mut (impl Write + ?Sized), chunks: &[Vec<u8>]) -> io::Result<()> {
    let count = u32::try_from(chunks.len()).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())?;
    chunks.iter().try_for_each(|chunk| put_bytes(out, chunk))
}

/// Decodes what [`put_state`] wrote.
pub(crate) fn state(reader: &mut Reader<'_>) -> Result<ShardState, DecodeError> {
    ShardState::assemble(state_chunks(reader)?)
}

/// The chunks [`put_state`] wrote, each as it was cut.
pub(crate) fn state_chunks<'a>(reader: &mut Reader<'a>) -> Result<Vec<&'a [u8]>, DecodeError> {
    let count = reader.read::<u32>()?;
    (0..count).map(|_| reader.bytes()).collect()
}
