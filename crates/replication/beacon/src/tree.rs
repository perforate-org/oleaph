//! The hash tree over the shares of a deal: over those of each secret, and
//! over the secrets.

use std::sync::LazyLock;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Derived;

/// The derivation contexts of a share's hash and of that of two hashes. Fixed
/// forever.
static LEAF: LazyLock<Derived> = LazyLock::new(|| Derived::from_context("oleaph 2026-12 share"));
static NODE: LazyLock<Derived> =
    LazyLock::new(|| Derived::from_context("oleaph 2026-12 shares below"));

/// A hash in the tree.
pub(crate) type Hash = [u8; 32];

/// The hash of all the shares of a deal, which the ledger holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Root(Hash);

impl Root {
    pub(crate) const fn new(hash: Hash) -> Self {
        Self(hash)
    }

    /// Its bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Reads the 32 bytes that [`Root::as_bytes`] gives.
    ///
    /// # Errors
    ///
    /// When there are fewer.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        reader.read().map(Self)
    }
}

/// The hash of a share.
pub(crate) fn leaf(share: &[u8]) -> Hash {
    LEAF.hash([share])
}

fn node(left: &Hash, right: &Hash) -> Hash {
    NODE.hash([left, right])
}

/// A tree over some hashes, and as many of nothing as make their number a
/// power of two.
#[derive(Debug)]
pub(crate) struct Tree {
    /// The hashes, those over each two of them, and so on.
    levels: Vec<Vec<Hash>>,
    top: Hash,
}

impl Tree {
    /// That over `level`.
    pub(crate) fn over(mut level: Vec<Hash>) -> Self {
        level.resize(level.len().next_power_of_two(), [0; 32]);
        let mut levels = Vec::new();
        loop {
            if let [top] = level[..] {
                return Self { levels, top };
            }
            let (pairs, _) = level.as_chunks::<2>();
            let above = pairs.iter().map(|[left, right]| node(left, right));
            let above = above.collect();
            levels.push(std::mem::replace(&mut level, above));
        }
    }

    pub(crate) const fn top(&self) -> Hash {
        self.top
    }

    /// What shows that the hash at `at` is there, from the bottom up.
    pub(crate) fn path(&self, at: usize) -> Vec<Hash> {
        let mut at = at;
        let beside = self.levels.iter().filter_map(|level| {
            let hash = level.get(at ^ 1).copied();
            at >>= 1;
            hash
        });
        beside.collect()
    }
}

/// The top of the tree where `hash` is at `at`, as `path` shows: `None` if the
/// path is not as long as one is where there are `count`.
pub(crate) fn climb(hash: Hash, (at, count): (usize, usize), path: &[Hash]) -> Option<Hash> {
    let height = usize::try_from(count.next_power_of_two().trailing_zeros()).ok()?;
    if at >= count || path.len() != height {
        return None;
    }
    let (top, _) = path.iter().fold((hash, at), |(below, place), beside| {
        let above = if place & 1 == 0 {
            node(&below, beside)
        } else {
            node(beside, &below)
        };
        (above, place >> 1)
    });
    Some(top)
}

#[cfg(test)]
mod tests {
    use super::{Tree, climb, leaf};

    #[test]
    fn a_path_leads_to_the_top_from_its_place_alone() {
        for count in 1..=9_u8 {
            let hashes: Vec<_> = (0..count).map(|i| leaf(&[i])).collect();
            let tree = Tree::over(hashes.clone());
            for (at, hash) in hashes.iter().enumerate() {
                let path = tree.path(at);
                let of = usize::from(count);
                assert_eq!(climb(*hash, (at, of), &path), Some(tree.top()));
                let mut others = (0..of).filter(|other| *other != at);
                assert!(others.all(|other| climb(*hash, (other, of), &path) != Some(tree.top())));
                assert_eq!(climb(*hash, (of, of), &path), None);
                let longer = [path, vec![[0; 32]]].concat();
                assert_eq!(climb(*hash, (at, of), &longer), None);
            }
        }
    }
}
