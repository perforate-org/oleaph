//! What a snapshot holds: what a replica keeps with its state, and the
//! state.
//!
//! ```text
//! state = (length u32 chunk)* 0 u32
//!         a shard's state as `oleaph_shard::ShardState::chunks_after` cuts it
//! ```

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_levels::Release;
use oleaph_shard::{ShardState, ShardStateOn};
use oleaph_storage::Keys;

/// What a snapshot says of the state it holds, written before the state:
/// where in the log the state is, and what else a replica keeps with it.
pub(crate) trait Meta: Sized {
    /// Appends its encoding to `out`.
    fn put(&self, out: &mut Vec<u8>);

    /// Reads what [`Meta::put`] wrote, for `release` to go on from the state.
    ///
    /// # Errors
    ///
    /// When `reader` holds no such meta, or it is of a state that `release`
    /// cannot go on from: nothing that comes after may be read then.
    fn read(release: Release, reader: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

/// The chunks of `state`, from its head, as [`ShardState::chunks_after`]
/// cuts them, each cut as it is taken: what [`put_state`] encodes.
///
/// One is an error when a key, a value or a lock is too long for its
/// prefix, or the medium fails.
pub(crate) fn cut<M: Keys>(
    state: &ShardStateOn<M>,
) -> impl Iterator<Item = io::Result<Vec<u8>>> + '_ {
    let chunks = state.chunks_after(None);
    chunks.map(|chunk| chunk.map(|(bytes, _)| bytes))
}

/// Encodes a shard's state in its chunks, as [`cut`] cuts it, and returns
/// how long each is.
///
/// # Errors
///
/// When `out` fails or a chunk does, is empty or is longer than `u32::MAX`.
pub(crate) fn put_state<C: AsRef<[u8]>>(
    out: &mut (impl Write + ?Sized),
    chunks: impl IntoIterator<Item = io::Result<C>>,
) -> io::Result<Vec<usize>> {
    let mut lens = Vec::new();
    for chunk in chunks {
        let chunk = chunk?;
        let chunk = chunk.as_ref();
        if chunk.is_empty() {
            return Err(io::Error::other("an empty chunk of a state"));
        }
        put_bytes(out, chunk)?;
        lens.push(chunk.len());
    }
    put_bytes(out, &[])?;
    Ok(lens)
}

/// Decodes what [`put_state`] wrote, which a checksum covers.
pub(crate) fn state(reader: &mut Reader<'_>) -> Result<ShardState, DecodeError> {
    ShardState::assemble_kept(state_chunks(reader)?)
}

/// The chunks [`put_state`] wrote, each as it was cut.
pub(crate) fn state_chunks<'a>(reader: &mut Reader<'a>) -> Result<Vec<&'a [u8]>, DecodeError> {
    let mut chunks = Vec::new();
    loop {
        match reader.bytes()? {
            [] => return Ok(chunks),
            chunk => chunks.push(chunk),
        }
    }
}
