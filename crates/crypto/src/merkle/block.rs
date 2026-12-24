//! BLAKE3 in a key derived from a context, quick for a few bytes.
//!
//! A tree hashes mostly inputs of one or two of BLAKE3's 64-byte blocks. Its
//! hasher is made for long ones: it holds a stack of hashes that takes
//! longer to set up than such an input takes to hash. So these are hashed
//! with what the hasher itself calls for each block, which the `blake3`
//! crate shows but does not promise to keep; the tests hold it to what the
//! hasher gives.

use std::num::NonZero;

use blake3::hazmat::{ContextKey, HasherExt as _, hash_derive_key_context};
use blake3::platform::{Platform, le_bytes_from_words_32, words_from_le_bytes_32};

/// How many bytes of input one BLAKE3 chunk counter step stands for.
pub(super) const CHUNK: u64 = 1024;

/// How many bytes a block holds.
const BLOCK: usize = 64;

/// The most bytes [`Derived::hash`] hashes without the hasher.
const SHORT: usize = 128;

/// BLAKE3's flags of a block: that it is a chunk's first, or its last, that
/// it ends a whole input, and that it is hashed in a derived key.
const START: u8 = 1;
const END: u8 = 2;
const ROOT: u8 = 8;
const DERIVED: u8 = 64;

/// The flags of a block that is a whole input, and of the first and the
/// last of an input of two.
const WHOLE: u8 = DERIVED + START + END + ROOT;
const FIRST: u8 = DERIVED + START;
const LAST: u8 = DERIVED + END + ROOT;

/// The key derived from a context, to hash in.
pub(super) struct Derived {
    context: ContextKey,
    /// `context` in the words BLAKE3 computes in.
    key: [u32; 8],
    platform: Platform,
}

impl Derived {
    /// The key derived from `context`.
    pub(super) fn from(context: &str) -> Self {
        let context = hash_derive_key_context(context);
        Self {
            context,
            key: words_from_le_bytes_32(&context),
            platform: Platform::detect(),
        }
    }

    /// A hasher in the key, to be given its input part by part.
    pub(super) fn hasher(&self) -> blake3::Hasher {
        blake3::Hasher::new_from_context_key(&self.context)
    }

    /// The hash of `parts` one after another.
    pub(super) fn hash<const N: usize>(&self, parts: [&[u8]; N]) -> [u8; 32] {
        self.short(parts).unwrap_or_else(|| {
            let mut hasher = self.hasher();
            for part in parts {
                let _hasher = hasher.update(part);
            }
            *hasher.finalize().as_bytes()
        })
    }

    /// The chaining value of the chunk that holds `block` alone, `place`
    /// bytes into the input.
    pub(super) fn chunk(&self, place: u64, block: &[u8; BLOCK]) -> [u8; 32] {
        let mut hash = [0; 32];
        self.platform.hash_many(
            &[block],
            &self.key,
            place.checked_div(CHUNK).unwrap_or_default(),
            blake3::IncrementCounter::No,
            DERIVED,
            START,
            END,
            &mut hash,
        );
        hash
    }

    /// As [`hash`](Self::hash), or `None` if they are longer than [`SHORT`].
    fn short<const N: usize>(&self, parts: [&[u8]; N]) -> Option<[u8; 32]> {
        let mut input = [0; SHORT];
        let mut rest = input.as_mut_slice();
        for part in parts {
            let (held, after) = rest.split_at_mut_checked(part.len())?;
            held.copy_from_slice(part);
            rest = after;
        }
        let len = SHORT.saturating_sub(rest.len());
        let (first, second) = input.split_first_chunk::<BLOCK>()?;
        let hash = if let Some(beyond) = len.checked_sub(BLOCK).and_then(NonZero::new) {
            let first = self.compress(self.key, first, BLOCK, FIRST)?;
            self.compress(first, second.first_chunk()?, beyond.get(), LAST)?
        } else {
            self.compress(self.key, first, len, WHOLE)?
        };
        Some(le_bytes_from_words_32(&hash))
    }

    /// The chaining value after `chained` and the first `len` bytes of
    /// `block`, of an input's first chunk.
    fn compress(
        &self,
        chained: [u32; 8],
        block: &[u8; BLOCK],
        len: usize,
        flags: u8,
    ) -> Option<[u32; 8]> {
        let mut hash = chained;
        let len = u8::try_from(len).ok()?;
        self.platform
            .compress_in_place(&mut hash, block, len, 0, flags);
        Some(hash)
    }
}

#[cfg(test)]
mod tests {
    use blake3::hazmat::HasherExt as _;
    use blake3::platform::Platform;

    use super::{CHUNK, Derived};

    const CONTEXT: &str = "oleaph-crypto 2026-12 merkle block tests";

    /// The key, on this processor and on one with no wide registers.
    fn keys() -> [Derived; 2] {
        let plain = Derived {
            platform: Platform::Portable,
            ..Derived::from(CONTEXT)
        };
        [Derived::from(CONTEXT), plain]
    }

    /// The first `len` bytes of an input no two blocks of which are alike.
    fn input(len: u16) -> Vec<u8> {
        (0..len)
            .map(|at| at.to_le_bytes()[usize::from(at % 2)])
            .collect()
    }

    #[test]
    fn an_input_of_any_length_has_the_hash_blake3_gives_it() {
        let [here, plain] = keys();
        for len in (0..=200).chain(1020..=1030) {
            let input = input(len);
            let whole = blake3::derive_key(CONTEXT, &input);
            assert_eq!(here.hash([&input]), whole, "{len} bytes");
            assert_eq!(plain.hash([&input]), whole, "{len} bytes, plainly");
        }
    }

    #[test]
    fn an_input_in_parts_has_the_hash_of_the_whole() {
        let [key, _] = keys();
        for len in [50, 64, 100, 128, 200] {
            let input = input(len);
            let whole = blake3::derive_key(CONTEXT, &input);
            for cut in [0, 7, 40, input.len()] {
                let (head, tail) = input.split_at(cut);
                assert_eq!(key.hash([head, &[], tail]), whole, "{len} cut at {cut}");
            }
        }
    }

    #[test]
    fn only_short_inputs_go_without_the_hasher() {
        let [key, _] = keys();
        assert!(key.short([&[1; 100], &[2; 28]]).is_some(), "two blocks");
        assert_eq!(key.short([&[1; 100], &[2; 29]]), None, "a byte more");
    }

    #[test]
    fn a_chunk_has_the_chaining_value_blake3_gives_it() {
        let block = std::array::from_fn(|at| u8::try_from(at).unwrap());
        for key in keys() {
            for number in [0, 1, 8, 9, 1 << 33, (1 << 36) + 5] {
                let place = number * CHUNK;
                let mut hasher = key.hasher();
                let _hasher = hasher.set_input_offset(place).update(&block);
                assert_eq!(
                    key.chunk(place, &block),
                    hasher.finalize_non_root(),
                    "{number}"
                );
            }
        }
    }
}
