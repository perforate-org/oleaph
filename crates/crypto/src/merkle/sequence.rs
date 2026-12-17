//! A Merkle tree over items in a row, and proofs of which item stands at
//! a place in it: what a block's commands are named by, so that one of
//! them is shown without the others.
//!
//! Unlike a [`Tree`](super::Tree) it has no keys: an item is found by its
//! place, and the tree is built at once from all of them, two hashes an
//! item. A [`Sequence`] names the items and how many they are by one
//! [`Digest`]; a [`Placed`] is the hashes beside the way from one item up
//! to it.
//!
//! ```
//! use oleaph_crypto::merkle::Sequence;
//!
//! let items = [&b"first"[..], b"second", b"third"];
//! let sequence = Sequence::of(items);
//! let placed = sequence.placed(2).ok_or("no third item")?;
//! assert_eq!(placed.root(b"third"), Some(sequence.root()));
//! assert_ne!(placed.root(b"second"), Some(sequence.root()));
//! # Ok::<(), &str>(())
//! ```

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};

use super::Digest;

/// Derives the key an item is hashed with.
const ITEM: &str = "oleaph 2026-12 merkle sequence item";

/// Derives the key two hashes side by side are hashed with.
const PAIR: &str = "oleaph 2026-12 merkle sequence pair";

/// Derives the key the top hash is hashed with, after how many items
/// there are.
const WHOLE: &str = "oleaph 2026-12 merkle sequence whole";

/// How many hashes a [`Placed`] holds at most: a row of `u32::MAX` items
/// is that many pairs high.
const HEIGHT: usize = 32;

/// The keys of the three kinds of hash, which differ so that no item
/// passes for a pair of hashes, nor a row for part of a longer one.
struct Keys {
    item: [u8; 32],
    pair: [u8; 32],
    whole: [u8; 32],
}

impl Keys {
    fn new() -> Self {
        Self {
            item: blake3::derive_key(ITEM, &[]),
            pair: blake3::derive_key(PAIR, &[]),
            whole: blake3::derive_key(WHOLE, &[]),
        }
    }

    fn item(&self, item: &[u8]) -> Digest {
        Digest::new(*blake3::keyed_hash(&self.item, item).as_bytes())
    }

    fn pair(&self, left: Digest, right: Digest) -> Digest {
        let mut hasher = blake3::Hasher::new_keyed(&self.pair);
        let _left = hasher.update(left.as_bytes());
        let _right = hasher.update(right.as_bytes());
        Digest::new(*hasher.finalize().as_bytes())
    }

    fn whole(&self, count: u32, top: Option<Digest>) -> Digest {
        let mut hasher = blake3::Hasher::new_keyed(&self.whole);
        let _count = hasher.update(&count.to_le_bytes());
        if let Some(top) = top {
            let _top = hasher.update(top.as_bytes());
        }
        Digest::new(*hasher.finalize().as_bytes())
    }
}

/// Where an item stands in a row of `count`, as the walk up from it
/// goes: each step tells what stands beside it.
#[derive(Debug, Clone, Copy)]
struct Walk {
    at: u32,
    width: u32,
}

/// What stands beside a place in one level of the tree.
enum Beside {
    /// A hash on its left.
    Left,
    /// A hash on its right.
    Right,
    /// Nothing: it is the last of an odd level, and goes up as it is.
    Nothing,
}

impl Walk {
    const fn new(at: u32, count: u32) -> Option<Self> {
        if at < count {
            Some(Self { at, width: count })
        } else {
            None
        }
    }

    /// What stands beside the place in this level, or `None` at the top.
    const fn beside(self) -> Option<Beside> {
        if self.width <= 1 {
            None
        } else if self.at & 1 == 1 {
            Some(Beside::Left)
        } else if self.at == self.width.saturating_sub(1) {
            Some(Beside::Nothing)
        } else {
            Some(Beside::Right)
        }
    }

    /// The place in the level above.
    const fn up(self) -> Self {
        Self {
            at: self.at >> 1,
            width: (self.width >> 1).saturating_add(self.width & 1),
        }
    }
}

/// The tree over a row of items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sequence {
    /// The hashes of each level, the items' first: no level is empty,
    /// and the last holds one hash.
    levels: Vec<Vec<Digest>>,
    root: Digest,
}

impl Sequence {
    /// The tree over `items`, in their order.
    #[must_use]
    pub fn of<'a>(items: impl IntoIterator<Item = &'a [u8]>) -> Self {
        let keys = Keys::new();
        let mut level: Vec<Digest> = items.into_iter().map(|item| keys.item(item)).collect();
        // A row is no longer than a `u32` counts: a longer one would not
        // fit in memory as hashes.
        let count = u32::try_from(level.len()).unwrap_or(u32::MAX);
        let mut levels = Vec::new();
        // Each row above halves the one below, rounding up, so the rows
        // above the items are as many as the items' count has bits.
        let above = level.len().checked_next_power_of_two();
        let above = above.map_or(usize::BITS, usize::trailing_zeros);
        for _ in 0..above {
            let halved = level
                .chunks(2)
                .filter_map(|beside| match beside {
                    [left, right] => Some(keys.pair(*left, *right)),
                    [alone] => Some(*alone),
                    _ => None,
                })
                .collect();
            levels.push(core::mem::replace(&mut level, halved));
        }
        let root = keys.whole(count, level.first().copied());
        if !level.is_empty() {
            levels.push(level);
        }
        Self { levels, root }
    }

    /// The hash that names the items, their order and how many they are.
    #[must_use]
    pub const fn root(&self) -> Digest {
        self.root
    }

    /// How many items it is over.
    #[must_use]
    pub fn count(&self) -> u32 {
        let items = self.levels.first().map_or(0, Vec::len);
        u32::try_from(items).unwrap_or(u32::MAX)
    }

    /// What shows the item at `at`, counted from 0, or `None` when the
    /// row is no longer than that.
    #[must_use]
    pub fn placed(&self, at: u32) -> Option<Placed> {
        let count = self.count();
        let mut walk = Walk::new(at, count)?;
        let mut path = Vec::new();
        for level in &self.levels {
            let beside = match walk.beside() {
                Some(Beside::Left) => walk.at.checked_sub(1),
                Some(Beside::Right) => walk.at.checked_add(1),
                Some(Beside::Nothing) | None => None,
            };
            if let Some(beside) = beside {
                path.push(*level.get(usize::try_from(beside).ok()?)?);
            }
            walk = walk.up();
        }
        Some(Placed { at, count, path })
    }
}

/// What shows that an item stands at one place in a row: the place, how
/// long the row is, and the hashes beside the way up from the item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    at: u32,
    count: u32,
    path: Vec<Digest>,
}

impl Placed {
    /// The place, counted from 0.
    #[must_use]
    pub const fn at(&self) -> u32 {
        self.at
    }

    /// How many items the row holds.
    #[must_use]
    pub const fn count(&self) -> u32 {
        self.count
    }

    /// The root of the row in which `item` stands at this place: for one
    /// who trusts a root to compare with. `None` when the hashes are not
    /// as many as the way up from the place is long.
    #[must_use]
    pub fn root(&self, item: &[u8]) -> Option<Digest> {
        let keys = Keys::new();
        let mut walk = Walk::new(self.at, self.count)?;
        let mut hash = keys.item(item);
        let mut path = self.path.iter().copied();
        while let Some(beside) = walk.beside() {
            hash = match beside {
                Beside::Left => keys.pair(path.next()?, hash),
                Beside::Right => keys.pair(hash, path.next()?),
                Beside::Nothing => hash,
            };
            walk = walk.up();
        }
        path.next()
            .is_none()
            .then(|| keys.whole(self.count, Some(hash)))
    }

    /// Writes the place, the length of the row, how many hashes there
    /// are, one byte, and the hashes.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        out.write_all(&self.at.to_le_bytes())?;
        out.write_all(&self.count.to_le_bytes())?;
        // No more than `HEIGHT` are made or read.
        let hashes = u8::try_from(self.path.len()).unwrap_or(u8::MAX);
        out.write_all(&[hashes])?;
        for hash in &self.path {
            out.write_all(hash.as_bytes())?;
        }
        Ok(())
    }

    /// Reads what [`Placed::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, the place is past the row, or the
    /// hashes are more than any row is high.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let at = reader.read::<u32>()?;
        let count = reader.read::<u32>()?;
        let hashes = reader.read::<u8>()?;
        if at >= count || usize::from(hashes) > HEIGHT {
            return Err(DecodeError::Invalid);
        }
        let path = (0..hashes)
            .map(|_| reader.read().map(Digest::new))
            .collect::<Result<_, _>>()?;
        Ok(Self { at, count, path })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use proptest::prelude::*;

    use super::{HEIGHT, Placed, Sequence};

    fn row(count: u32) -> Vec<Vec<u8>> {
        (0..count).map(|item| item.to_le_bytes().to_vec()).collect()
    }

    fn of(items: &[Vec<u8>]) -> Sequence {
        Sequence::of(items.iter().map(Vec::as_slice))
    }

    #[test]
    fn a_row_is_named_by_its_items_their_order_and_their_number() {
        let three = of(&row(3));
        assert_eq!(three.count(), 3);
        assert_eq!(three.root(), of(&row(3)).root(), "the same again");
        let mut swapped = row(3);
        swapped.swap(0, 1);
        assert_ne!(of(&swapped).root(), three.root(), "another order");
        assert_ne!(of(&row(2)).root(), three.root(), "one fewer");
        assert_ne!(of(&row(4)).root(), three.root(), "one more");
        let none = of(&[]);
        assert_eq!(none.count(), 0);
        assert_ne!(none.root(), of(&[Vec::new()]).root(), "an empty item");
        assert_eq!(none.placed(0), None, "nothing to show");
        // One item alone is a row too, shown with no hash beside it.
        let one = of(&row(1));
        assert_eq!(one.count(), 1);
        let placed = one.placed(0).unwrap();
        assert_eq!(placed.root(&row(1)[0]), Some(one.root()));
        assert_eq!(one.placed(1), None, "no second");
    }

    #[test]
    fn two_hashes_are_no_item_and_a_short_row_no_part_of_a_longer() {
        let pair = of(&row(2));
        // The pair's two hashes, as one item of a row of one.
        let joined: Vec<u8> = pair.levels[0]
            .iter()
            .flat_map(|hash| hash.as_bytes().to_vec())
            .collect();
        let alone = of(&[joined]);
        assert_ne!(alone.levels.last(), pair.levels.last(), "the top hash");
        assert_ne!(alone.root(), pair.root());
        // The left half of four, alone, is another row.
        let four = of(&row(4));
        assert_ne!(of(&row(2)).root(), four.root());
        assert_ne!(pair.levels.last(), four.levels.last());
    }

    #[test]
    fn a_place_past_the_row_or_with_too_many_hashes_does_not_read() {
        let placed = of(&row(5)).placed(4).unwrap();
        let mut bytes = Vec::new();
        placed.encode(&mut bytes).unwrap();
        assert_eq!(
            bytes.len(),
            4 + 4 + 1 + 32,
            "the last of five goes up alone twice"
        );
        let read = |written: &[u8]| {
            let mut reader = Reader::new(written);
            Placed::decode(&mut reader)
        };
        assert_eq!(read(&bytes), Ok(placed));
        let mut past = bytes.clone();
        past[..4].copy_from_slice(&5_u32.to_le_bytes());
        assert!(read(&past).is_err(), "the sixth of five");
        let mut tall = bytes.clone();
        tall[8] = u8::try_from(HEIGHT).unwrap() + 1;
        assert_eq!(
            read(&tall),
            Err(DecodeError::Invalid),
            "higher than any row"
        );
        tall[8] = u8::try_from(HEIGHT).unwrap();
        assert_eq!(read(&tall), Err(DecodeError::Truncated), "as high as one");
        assert!(read(&bytes[..bytes.len() - 1]).is_err(), "cut short");
    }

    proptest! {
        #[test]
        fn each_item_is_shown_at_its_place_and_no_other(count in 1_u32..70, here in 0_u32..70, there in 0_u32..70) {
            let items = row(count);
            let sequence = of(&items);
            let at = here.checked_rem(count).unwrap();
            let placed = sequence.placed(at).unwrap();
            prop_assert_eq!(placed.at(), at);
            prop_assert_eq!(placed.count(), count);
            let item = &items[usize::try_from(at).unwrap()];
            prop_assert_eq!(placed.root(item), Some(sequence.root()));
            prop_assert_eq!(sequence.placed(count), None);
            // No other item passes at the place, nor the item at another.
            let other = there.checked_rem(count).unwrap();
            if other != at {
                let wrong = &items[usize::try_from(other).unwrap()];
                prop_assert_ne!(placed.root(wrong), Some(sequence.root()));
                let elsewhere = Placed { at: other, ..placed.clone() };
                prop_assert_ne!(elsewhere.root(item), Some(sequence.root()));
            }
            // Nor in a row of another length, nor with a hash more or fewer.
            let longer = Placed { count: count.saturating_add(1), ..placed.clone() };
            prop_assert_ne!(longer.root(item), Some(sequence.root()));
            let mut more = placed.clone();
            more.path.push(sequence.root());
            prop_assert_eq!(more.root(item), None);
            if let Some(_dropped) = placed.path.last() {
                let mut fewer = placed.clone();
                let _last = fewer.path.pop();
                prop_assert_eq!(fewer.root(item), None);
            }
            let mut bytes = Vec::new();
            placed.encode(&mut bytes).unwrap();
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Placed::decode(&mut reader), Ok(placed));
            prop_assert!(reader.finish().is_ok());
        }
    }
}

#[cfg(kani)]
mod proofs {
    use oleaph_codec::Reader;

    use super::Placed;

    /// Reading a place never panics, whatever the bytes.
    #[kani::proof]
    #[kani::unwind(4)]
    fn decode_is_total() {
        let bytes: [u8; 12] = kani::any();
        let len: usize = kani::any_where(|len| *len <= bytes.len());
        let _read = Placed::decode(&mut Reader::new(&bytes[..len]));
    }
}
