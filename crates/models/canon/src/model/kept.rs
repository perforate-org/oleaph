//! The keys and values of the tokens that were read.

use rayon::prelude::*;
use sha2::{Digest as _, Sha256};

use super::{HEAD, KEPT};
use crate::{
    Digest,
    digits::{exponent, scale, whole},
};

/// The positions that one leaf of the digest covers.
pub(crate) const LEAF: usize = 64;

/// Numbers of a head as whole numbers of 23 bits.
pub(super) type Numbers = [i32; HEAD];

/// Keys or values of a head, one row for each token read, each with its power of
/// two.
#[derive(Debug, Default)]
pub(super) struct Rows {
    numbers: Vec<Numbers>,
    exponents: Vec<i32>,
}

/// `row` as whole numbers, and its power of two.
pub(super) fn wholes(row: &[f32]) -> (Numbers, i32) {
    let exponent = exponent(row);
    let scale = scale(exponent);
    let mut numbers = [0; HEAD];
    for (number, &x) in numbers.iter_mut().zip(row) {
        *number = whole(x, scale);
    }
    (numbers, exponent)
}

impl Rows {
    fn push(&mut self, (numbers, exponent): (Numbers, i32)) {
        self.numbers.push(numbers);
        self.exponents.push(exponent);
    }

    /// Those of the first `count` tokens.
    pub(super) fn first(&self, count: usize) -> (&[Numbers], &[i32]) {
        (
            self.numbers.get(..count).unwrap_or(&self.numbers),
            self.exponents.get(..count).unwrap_or(&self.exponents),
        )
    }

    fn truncate(&mut self, length: usize) {
        self.numbers.truncate(length);
        self.exponents.truncate(length);
    }

    /// The digests of every [`LEAF`] tokens: the exponents, then the numbers.
    fn leaves(&self) -> impl Iterator<Item = Digest> {
        let parts = self.numbers.chunks(LEAF).zip(self.exponents.chunks(LEAF));
        parts.map(|(numbers, exponents)| {
            let all = exponents.iter().chain(numbers.as_flattened());
            let bytes: Vec<u8> = all.flat_map(|number| number.to_le_bytes()).collect();
            Sha256::new_with_prefix([0])
                .chain_update(bytes)
                .finalize()
                .into()
        })
    }
}

/// The keys and values of one text in one layer, by head.
#[derive(Debug, Default)]
pub(crate) struct Kept([(Rows, Rows); KEPT]);

impl Kept {
    /// The keys and the values of `head`.
    pub(super) fn head(&self, head: usize) -> Option<&(Rows, Rows)> {
        self.0.get(head)
    }

    /// Adds a token's keys and values, those of each head in turn.
    pub(super) fn push(&mut self, rows: impl Iterator<Item = [(Numbers, i32); 2]>) {
        for ((keys, values), [key, value]) in self.0.iter_mut().zip(rows) {
            keys.push(key);
            values.push(value);
        }
    }

    /// Forgets all tokens after the first `length`.
    pub(crate) fn truncate(&mut self, length: usize) {
        for (keys, values) in &mut self.0 {
            keys.truncate(length);
            values.truncate(length);
        }
    }
}

/// The digest of a text's keys and values in each of its layers: the root of a
/// tree over them, by layer, by head, the keys before the values.
pub(crate) fn root(layers: &[&Kept]) -> Digest {
    let leaves = layers
        .par_iter()
        .flat_map_iter(|kept| &kept.0)
        .flat_map_iter(|(keys, values)| keys.leaves().chain(values.leaves()));
    tree(leaves.collect())
}

/// The root of a tree over `level`.
pub(crate) fn tree(mut level: Vec<Digest>) -> Digest {
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|pair| match *pair {
                [left, right] => Sha256::new_with_prefix([1])
                    .chain_update(left)
                    .chain_update(right)
                    .finalize()
                    .into(),
                _ => pair.first().copied().unwrap_or_default(),
            })
            .collect();
    }
    level.first().copied().unwrap_or_default()
}
