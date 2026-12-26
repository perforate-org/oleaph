//! Base32 (RFC 4648) in lowercase and without padding, as the Internet
//! Computer's principals and the names of content (CIDs) are written.

/// The alphabet.
const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// Where each of the eight symbols of a 40-bit block starts, from the top
/// of a `u64` that holds the block in its top five bytes.
const SHIFTS: [u32; 8] = [59, 54, 49, 44, 39, 34, 29, 24];

/// How many symbols encode a block of `n` bytes, for `n` up to five.
const SYMBOLS: [usize; 6] = [0, 2, 4, 5, 7, 8];

/// `bytes` in lowercase base32, without padding.
#[must_use]
pub fn encode(bytes: &[u8]) -> String {
    let mut text = String::new();
    for chunk in bytes.chunks(5) {
        let mut block = [0; 8];
        block
            .iter_mut()
            .zip(chunk)
            .for_each(|(to, from)| *to = *from);
        let value = u64::from_be_bytes(block);
        let count = SYMBOLS.get(chunk.len()).copied().unwrap_or_default();
        for shift in SHIFTS.into_iter().take(count) {
            text.push(symbol(value >> shift));
        }
    }
    text
}

/// The base32 symbol of the low five bits of `value`.
fn symbol(value: u64) -> char {
    let index = usize::try_from(value & 0x1f).unwrap_or_default();
    ALPHABET
        .get(index)
        .map_or('a', |symbol| char::from(*symbol))
}

/// What [`encode`] writes, read back; `None` for anything else.
#[must_use]
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    for chunk in text.as_bytes().chunks(8) {
        let count = SYMBOLS.iter().position(|symbols| *symbols == chunk.len())?;
        let mut value: u64 = 0;
        for (symbol, shift) in chunk.iter().zip(SHIFTS) {
            let index = ALPHABET.iter().position(|known| known == symbol)?;
            value |= u64::try_from(index).ok()? << shift;
        }
        let block = value.to_be_bytes();
        // What is left over is padding, which [`encode`] writes as zeros.
        if block.iter().skip(count).any(|byte| *byte != 0) {
            return None;
        }
        bytes.extend(block.iter().take(count));
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{decode, encode};

    #[test]
    fn bytes_read_as_the_standard_writes_them() {
        let cases = [("", ""), ("f", "my"), ("fo", "mzxq"), ("foo", "mzxw6")];
        let more = [
            ("foob", "mzxw6yq"),
            ("fooba", "mzxw6ytb"),
            ("foobar", "mzxw6ytboi"),
        ];
        for (bytes, text) in cases.into_iter().chain(more) {
            assert_eq!(encode(bytes.as_bytes()), text);
            assert_eq!(decode(text).as_deref(), Some(bytes.as_bytes()));
        }
        for text in ["m", "MY", "mz", "my======", "m1"] {
            assert_eq!(decode(text), None, "{text}");
        }
    }

    proptest! {
        #[test]
        fn bytes_come_back(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            prop_assert_eq!(decode(&encode(&bytes)), Some(bytes));
        }
    }
}
