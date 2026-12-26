//! What names a piece: the root of a tree of hashes over its bytes, and how
//! many there are (FRC-0069, the second version of a piece's CID).

use std::fmt;
use std::str::FromStr;

use data_encoding::BASE32_NOPAD;
use sha2::{Digest as _, Sha256};

/// How many bytes are spread over four leaves.
const QUAD: usize = 127;

/// How many bytes a node of the tree has.
const NODE: usize = 32;

/// How high the tree over one quad is.
const LOWEST: u8 = 2;

/// How high a tree a provider takes is at most: that of 64 GiB, which is the
/// longest piece the chain proves.
const HIGHEST: u8 = 31;

/// What every name starts with: a CID of the first version, of raw bytes
/// (`0x55`), by the hash `fr32-sha2-256-trunc254-padded-binary-tree` (`0x1011`).
const PREFIX: [u8; 4] = [0x01, 0x55, 0x91, 0x20];

/// How the text of a CID in lowercase base32 starts.
const BASE32: char = 'b';

type Node = [u8; NODE];

/// The name of a piece, which says what bytes it holds.
///
/// ```
/// use oleaph_filecoin::PieceCid;
///
/// let name = PieceCid::of(&[0; 127]).unwrap();
/// let text = "bafkzcibcaabdomn3tgwgrh3g532zopskstnbrd2n3sxfqbze7rxt7vqn7veigmy";
/// assert_eq!(name.to_string(), text);
/// assert_eq!(text.parse(), Ok(name));
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PieceCid {
    root: Node,
    /// How high the tree is: it has two to that many leaves.
    height: u8,
    /// How many bytes there are.
    size: u64,
}

/// Why something names no piece.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not the name of a piece")]
#[non_exhaustive]
pub struct NotAPiece;

impl PieceCid {
    /// That of the piece that holds `bytes`: `None` if there are none, or too
    /// many for a piece.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Option<Self> {
        let size = u64::try_from(bytes.len()).ok()?;
        let height = height(size)?;
        // The roots of the whole trees so far, the highest first.
        let mut roots: Vec<(u8, Node)> = Vec::new();
        for quad in bytes.chunks(QUAD) {
            let [first, second, third, last] = spread(quad);
            let root = above(&above(&first, &second), &above(&third, &last));
            push(&mut roots, (LOWEST, root));
        }
        // The rest is over zeros.
        let (lowest, mut root) = roots.pop()?;
        let mut nothing = zeros(lowest);
        for level in lowest..height {
            root = match roots.pop_if(|(high, _)| *high == level) {
                Some((_, left)) => above(&left, &root),
                None => above(&root, &nothing),
            };
            nothing = above(&nothing, &nothing);
        }
        Some(Self { root, height, size })
    }

    /// How many bytes the piece holds.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.size
    }

    /// Its bytes, as the chain has them.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let room = room(self.height);
        let mut digest = varint(room.saturating_sub(self.size));
        digest.push(self.height);
        digest.extend(self.root);
        let len = u64::try_from(digest.len()).unwrap_or_default();
        [&PREFIX[..], &varint(len), &digest].concat()
    }

    /// The name that has `bytes`.
    ///
    /// # Errors
    ///
    /// When it is not that of a piece.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, NotAPiece> {
        let read = || {
            let (len, digest) = from_varint(bytes.strip_prefix(&PREFIX)?)?;
            let (padding, rest) = from_varint(digest)?;
            let (tall, root) = rest.split_first()?;
            let is_whole = u64::try_from(digest.len()) == Ok(len);
            let size = room(*tall).checked_sub(padding)?;
            let is_lowest = height(size) == Some(*tall);
            let name = Self {
                root: root.try_into().ok()?,
                height: *tall,
                size,
            };
            // A name is written in one way only.
            (is_whole && is_lowest && name.to_bytes() == bytes).then_some(name)
        };
        read().ok_or(NotAPiece)
    }
}

impl fmt::Display for PieceCid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = BASE32_NOPAD.encode(&self.to_bytes());
        write!(f, "{BASE32}{}", text.to_ascii_lowercase())
    }
}

impl fmt::Debug for PieceCid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PieceCid({self})")
    }
}

impl FromStr for PieceCid {
    type Err = NotAPiece;

    fn from_str(text: &str) -> Result<Self, NotAPiece> {
        let symbols = text.strip_prefix(BASE32).ok_or(NotAPiece)?;
        let bytes = BASE32_NOPAD.decode(symbols.to_ascii_uppercase().as_bytes());
        let name = Self::from_bytes(&bytes.map_err(|_| NotAPiece)?)?;
        if name.to_string() == text {
            Ok(name)
        } else {
            Err(NotAPiece)
        }
    }
}

/// How many bytes a tree `height` high has room for.
fn room(height: u8) -> u64 {
    let quads = 1_u64.checked_shl(height.saturating_sub(LOWEST).into());
    quads.unwrap_or(u64::MAX).saturating_mul(127)
}

/// How high the lowest tree over `len` bytes is, if they are a piece.
fn height(len: u64) -> Option<u8> {
    (LOWEST..=HIGHEST).find(|height| len > 0 && len <= room(*height))
}

/// `quad`, and zeros after it, as four leaves of 254 bits each: a field
/// element, in which the chain proves, has no room for 256.
fn spread(quad: &[u8]) -> [Node; 4] {
    // Each leaf starts six bits earlier in its byte than 32 bytes would.
    [(0, 0), (31, 6), (63, 4), (95, 2)].map(|(start, bits): (usize, u32)| {
        let rest = quad.iter().skip(start).chain(std::iter::repeat(&0));
        let next = rest.clone().skip(1);
        let mut leaf = [0; NODE];
        for ((to, low), high) in leaf.iter_mut().zip(rest).zip(next) {
            let both = u16::from_le_bytes([*low, *high]);
            let [byte, _] = both.wrapping_shr(bits).to_le_bytes();
            *to = byte;
        }
        truncated(leaf)
    })
}

/// `node` without its two highest bits.
const fn truncated(mut node: Node) -> Node {
    if let Some(last) = node.last_mut() {
        *last &= 0x3f;
    }
    node
}

/// The node above `left` and `right`.
fn above(left: &Node, right: &Node) -> Node {
    truncated(
        Sha256::new()
            .chain_update(left)
            .chain_update(right)
            .finalize()
            .into(),
    )
}

/// The root of a tree `height` high over zeros.
fn zeros(height: u8) -> Node {
    (0..height).fold([0; NODE], |node, _| above(&node, &node))
}

/// Puts `next` after the trees with `roots`, and joins those that are as high as
/// each other.
fn push(roots: &mut Vec<(u8, Node)>, mut next: (u8, Node)) {
    while let Some((_, left)) = roots.pop_if(|(height, _)| *height == next.0) {
        next = (next.0.saturating_add(1), above(&left, &next.1));
    }
    roots.push(next);
}

/// `number` seven bits at a time, the lowest first.
fn varint(number: u64) -> Vec<u8> {
    let digits = number.checked_ilog2().unwrap_or(0).div_euclid(7);
    let digit = |at: u32| {
        let [low, ..] = number.wrapping_shr(at.saturating_mul(7)).to_le_bytes();
        // All but the last say that another follows.
        if at < digits { low | 0x80 } else { low }
    };
    (0..=digits).map(digit).collect()
}

/// The number that `bytes` start with, and what follows it.
fn from_varint(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let end = bytes.iter().position(|byte| *byte < 0x80)?;
    let (number, rest) = bytes.split_at_checked(end.checked_add(1)?)?;
    let number = number.iter().rev().try_fold(0_u64, |number, byte| {
        number
            .checked_mul(0x80)?
            .checked_add(u64::from(byte & 0x7f))
    })?;
    Some((number, rest))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{HIGHEST, NotAPiece, PieceCid, from_varint, height, room, varint};

    /// `len` bytes that differ.
    fn counted(len: usize) -> Vec<u8> {
        (0..251).cycle().take(len).collect()
    }

    /// The names that Filecoin's own library gives (`@filoz/synapse-core` 0.13.5).
    #[test]
    fn a_piece_has_the_name_that_others_give_it() {
        let cases = [
            (
                vec![7],
                "bafkzcibcpybl65itthxeakjryjrm5v3oyzifjoicwda3k5rmqolwvsje3jkbimy",
            ),
            (
                vec![0; 127],
                "bafkzcibcaabdomn3tgwgrh3g532zopskstnbrd2n3sxfqbze7rxt7vqn7veigmy",
            ),
            (
                vec![255; 127],
                "bafkzcibcaabglc5ree3ir5ctv5iixkmc7fxgcupq2wxawjqyyfbyikv3z2jdwoi",
            ),
            (
                counted(128),
                "bafkzcibcpybqj7qkb57afev2spxmfdh2s3arntdku6yeeipwuhmsv4pnfgbewmy",
            ),
            (
                counted(254),
                "bafkzcibcaab7ghqm27x44irg4malohy6q3dbidvuvcfqmxciserl6wjuhk7h4ki",
            ),
            (
                counted(1000),
                "bafkzcibccaczkwakmxi5yn4p4xwck5asr7qyawoizfdhjtakqqrg2tivrdlb2ny",
            ),
            (
                counted(1 << 20),
                "bafkzcibeqcad6ec7b3pqt35rpozogshuebnijtmrs4mlfvqvgem7kqrdr5gnxaxjdu",
            ),
            (
                counted(1_560_581),
                "bafkzcibe7ppr6eb3dim2zvv3726acck3tsldul5i5gy5pa2xpwqd4tz2s4z4tnirbi",
            ),
        ];
        for (bytes, text) in cases {
            let name = PieceCid::of(&bytes).unwrap();
            assert_eq!(name.to_string(), text);
            assert_eq!(text.parse(), Ok(name));
            assert_eq!(usize::try_from(name.size()), Ok(bytes.len()));
        }
        assert_eq!(PieceCid::of(&[]), None);
    }

    #[test]
    fn a_tree_is_as_high_as_it_must_be() {
        let heights = [0, 1, 127, 128, 254, 255, 68_182_605_824, 68_182_605_825];
        let known = [
            None,
            Some(2),
            Some(2),
            Some(3),
            Some(3),
            Some(4),
            Some(31),
            None,
        ];
        assert_eq!(heights.map(height), known);
        assert_eq!(room(HIGHEST), 68_182_605_824);
    }

    #[test]
    fn what_no_one_names_so_is_no_name() {
        let name = PieceCid::of(b"one").unwrap();
        let (text, bytes) = (name.to_string(), name.to_bytes());
        assert_eq!(format!("{name:?}"), format!("PieceCid({text})"));
        let whole = text.strip_prefix('b').unwrap();
        let loud = format!("b{}", whole.to_uppercase());
        for no_name in [
            "",
            "b",
            whole,
            &format!("z{whole}"),
            &text.to_uppercase(),
            &loud,
        ] {
            assert_eq!(no_name.parse::<PieceCid>(), Err(NotAPiece), "{no_name}");
        }
        assert_eq!(PieceCid::from_bytes(&bytes), Ok(name));
        // Four bytes say the kind, then: how long the digest is, how many bytes
        // are padding, how high the tree is.
        for (at, other) in [(3, 0x21), (4, 33), (4, 35), (5, 0), (6, 1), (6, 32)] {
            let mut changed = bytes.clone();
            changed[at] = other;
            let named = PieceCid::from_bytes(&changed);
            assert!(named != Ok(name), "{at}: {named:?}");
        }
        for other in [&bytes[..bytes.len() - 1], &[&bytes[..], &[0]].concat()] {
            assert_eq!(PieceCid::from_bytes(other), Err(NotAPiece));
        }
        // 124 of 127 bytes are padding, not 128 and more, nor written longer.
        let padded = |padding: &[u8]| {
            let digest = [padding, &bytes[6..]].concat();
            let len = varint(digest.len().try_into().unwrap());
            PieceCid::from_bytes(&[&bytes[..4], &len, &digest].concat())
        };
        assert_eq!(padded(&[124]), Ok(name));
        assert_eq!(padded(&[127]), Err(NotAPiece), "none is empty");
        assert_eq!(padded(&[0x80, 1]), Err(NotAPiece));
        assert_eq!(padded(&[0xfc, 0]), Err(NotAPiece));
    }

    proptest! {
        #[test]
        fn numbers_come_back(number in any::<u64>(), shift in 0_u32..64) {
            let number = number >> shift;
            let bytes = varint(number);
            let more = [&bytes[..], &[0xff]].concat();
            prop_assert_eq!(from_varint(&more), Some((number, &[0xff][..])));
            prop_assert!(bytes.len() == 1 || bytes.last() != Some(&0));
        }

        #[test]
        fn reading_a_name_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..48)) {
            let _read = PieceCid::from_bytes(&[&super::PREFIX[..], &bytes].concat());
            let _number = from_varint(&bytes);
        }
    }
}
