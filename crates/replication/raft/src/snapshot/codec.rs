//! What a snapshot holds: what a replica keeps with its state, and the
//! state.
//!
//! ```text
//! state = (length u32 packed)* 0 u32
//! packed: a chunk of a shard's state as `oleaph_shard::ShardState::chunks_after`
//!         cuts it, packed as `oleaph_packed` says
//! ```

use std::io::{self, Write};
use std::iter;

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

/// How many bytes a chunk takes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Extent {
    packed: u64,
    plain: u64,
}

impl Extent {
    /// Written.
    pub(crate) const fn packed(self) -> u64 {
        self.packed
    }

    /// As it was cut.
    pub(crate) const fn plain(self) -> u64 {
        self.plain
    }
}

/// A length as one in a file.
pub(crate) fn length(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// The chunk that `packed` holds, which a checksum covers.
pub(crate) fn unpack(packed: &[u8]) -> Result<Vec<u8>, DecodeError> {
    oleaph_packed::unpack(packed, usize::MAX)
}

/// Encodes a shard's state in its chunks, as [`cut`] cuts it, each packed,
/// and returns what each takes.
///
/// # Errors
///
/// When `out` fails or a chunk does, is empty or is longer than `u32::MAX`.
pub(crate) fn put_state<C: AsRef<[u8]>>(
    out: &mut (impl Write + ?Sized),
    chunks: impl IntoIterator<Item = io::Result<C>>,
) -> io::Result<Vec<Extent>> {
    let mut taken = Vec::new();
    for chunk in chunks {
        let chunk = chunk?;
        let chunk = chunk.as_ref();
        if chunk.is_empty() {
            return Err(io::Error::other("an empty chunk of a state"));
        }
        let packed = oleaph_packed::pack_close(chunk);
        put_bytes(out, &packed)?;
        taken.push(Extent {
            packed: length(packed.len()),
            plain: length(chunk.len()),
        });
    }
    put_bytes(out, &[])?;
    Ok(taken)
}

/// Decodes what [`put_state`] wrote, which a checksum covers. It holds one
/// chunk unpacked at a time.
pub(crate) fn state(reader: &mut Reader<'_>) -> Result<ShardState, DecodeError> {
    let mut damage = None;
    let chunks = iter::from_fn(|| match reader.bytes() {
        Ok([]) => None,
        Ok(packed) => unpack(packed).map_err(|error| damage = Some(error)).ok(),
        Err(error) => {
            damage = Some(error);
            None
        }
    });
    let state = ShardState::assemble_kept(chunks);
    damage.map_or(state, Err)
}
