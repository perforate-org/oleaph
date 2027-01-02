//! What a token takes from those before it.

use rayon::prelude::*;

use super::{
    HALF, HEAD, KEPT,
    kept::{Kept, Numbers, Rows, wholes},
    norm::Norm,
};
use crate::{
    digits::{BITS, Kernel, Weights},
    files::{Files, Unfit},
    numbers::{count, double, exp2, low, nearest, pow2, sin_cos, single},
};

/// Where a token is: in which of the texts, and after how many others.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Spot {
    text: usize,
    position: usize,
}

impl Spot {
    pub(crate) const fn new(text: usize, position: usize) -> Self {
        Self { text, position }
    }

    /// The position of the token after it.
    pub(crate) fn next(self) -> u32 {
        u32::try_from(self.position).map_or(u32::MAX, |position| position.saturating_add(1))
    }
}

/// Matrices that give a token's queries, keys and values, and make one row of
/// what its heads took.
#[derive(Debug)]
pub(super) struct Attention {
    queries: Weights,
    keys: Weights,
    values: Weights,
    out: Weights,
    query_norm: Norm,
    key_norm: Norm,
}

impl Attention {
    pub(super) fn open(files: &Files, layer: usize) -> Result<Self, Unfit> {
        let name = |name: &str| format!("model.layers.{layer}.self_attn.{name}.weight");
        Ok(Self {
            queries: files.matrix(&name("q_proj"))?,
            keys: files.matrix(&name("k_proj"))?,
            values: files.matrix(&name("v_proj"))?,
            out: files.matrix(&name("o_proj"))?,
            query_norm: Norm::new(files.vector(&name("q_norm"))?),
            key_norm: Norm::new(files.vector(&name("k_norm"))?),
        })
    }

    /// Whether its matrices take and give `hidden` numbers.
    pub(super) fn fits(&self, hidden: usize) -> bool {
        let queries = self.queries.rows();
        [&self.queries, &self.keys, &self.values]
            .iter()
            .all(|matrix| matrix.cols() == hidden)
            && [&self.keys, &self.values]
                .iter()
                .all(|matrix| matrix.rows() == KEPT * HEAD)
            && queries > 0
            && queries.is_multiple_of(KEPT * HEAD)
            && (self.out.cols(), self.out.rows()) == (queries, hidden)
            && self.query_norm.length() == HEAD
            && self.key_norm.length() == HEAD
    }

    /// What `make` makes of the matrices that give the queries, the keys and the
    /// values, and of that which takes what the heads took.
    #[cfg(gpu)]
    pub(super) fn matrices<T>(&self, make: impl Fn(&Weights) -> T) -> [T; 4] {
        [&self.queries, &self.keys, &self.values, &self.out].map(make)
    }

    #[cfg(gpu)]
    pub(super) fn norms(&self) -> [&[f32]; 2] {
        [self.query_norm.factors(), self.key_norm.factors()]
    }

    /// What each token of `y`, at its one of `spots`, takes. Its keys and values
    /// are kept first: it takes from itself too, and from no later token.
    pub(super) fn taken(
        &self,
        y: &[f32],
        spots: &[Spot],
        kept: &mut [Kept],
        (angles, kernel): (&Angles, Kernel),
    ) -> Vec<f32> {
        // For each row of the keys, its token and which of the heads it is.
        let heads: Vec<(Spot, usize)> = spots
            .iter()
            .flat_map(|&spot| (0..KEPT).map(move |head| (spot, head)))
            .collect();
        let rows: Vec<[(Numbers, i32); 2]> = self
            .keys
            .times(y, kernel)
            .par_chunks_exact_mut(HEAD)
            .zip(self.values.times(y, kernel).par_chunks_exact(HEAD))
            .zip(&heads)
            .map(|((key, value), (spot, _))| {
                self.key_norm.scale_one(key);
                angles.turn(spot.position, key);
                [wholes(key), wholes(value)]
            })
            .collect();
        for (spot, own) in spots.iter().zip(rows.chunks_exact(KEPT)) {
            if let Some(text) = kept.get_mut(spot.text) {
                text.push(own.iter().copied());
            }
        }

        // Several heads of queries share one of keys.
        let sharing = self.queries.rows().checked_div(KEPT * HEAD).unwrap_or(0);
        let heads: Vec<(Spot, usize)> = heads
            .into_iter()
            .flat_map(|head| std::iter::repeat_n(head, sharing))
            .collect();
        let mut queries = self.queries.times(y, kernel);
        queries
            .par_chunks_exact_mut(HEAD)
            .zip(heads)
            .for_each(|(query, (spot, head))| {
                self.query_norm.scale_one(query);
                angles.turn(spot.position, query);
                if let Some(head) = kept.get(spot.text).and_then(|text| text.head(head)) {
                    take(query, head, spot.position.saturating_add(1));
                }
            });
        self.out.times(&queries, kernel)
    }
}

/// `log2(e) / sqrt(128)`: what a score is multiplied with to be a power of two.
const SHARP: f64 = std::f64::consts::LOG2_E * 0.088_388_347_648_318_45;
/// The bits of a share before they are divided by their sum, and after.
const SHARES: (i32, i32) = (40, 30);

/// Puts in place of `query` the mean of the first `count` of `values`, each
/// weighed by how well its one of `keys` answers the query.
fn take(query: &mut [f32], (keys, values): &(Rows, Rows), count: usize) {
    let (numbers, exponent) = wholes(query);
    let (keys, key_exponents) = keys.first(count);
    let (values, value_exponents) = values.first(count);
    let mut shares: Vec<f64> = keys
        .iter()
        .zip(key_exponents)
        .map(|(key, own)| {
            // At most 128 * 2^44: exact.
            let sum = numbers
                .iter()
                .zip(key)
                .map(|(&a, &b)| i64::from(a).wrapping_mul(i64::from(b)))
                .fold(0, i64::wrapping_add);
            let scaled = exponent.wrapping_add(*own).wrapping_sub(2 * BITS);
            let score = single(double(sum) * pow2(scaled));
            f64::from(single(f64::from(score) * SHARP))
        })
        .collect();
    let most = shares.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    // The shares are whole numbers, so that their sum has no order.
    let mut total = 0_i64;
    for share in &mut shares {
        let whole = nearest(exp2(*share - most) * pow2(SHARES.0));
        *share = double(whole);
        total = total.wrapping_add(whole);
    }
    let total = double(total);
    let top = value_exponents.iter().copied().max().unwrap_or(0);
    // They add up to about 2^30, so these sums stay below 2^53.
    let mut sums = [0_i64; HEAD];
    for ((share, value), own) in shares.iter().zip(values).zip(value_exponents) {
        let bits = SHARES.1.wrapping_add(*own).wrapping_sub(top).max(-200);
        let weight = i64::from(low(nearest(share / total * pow2(bits))));
        if weight != 0 {
            for (sum, &number) in sums.iter_mut().zip(value) {
                *sum = sum.wrapping_add(weight.wrapping_mul(i64::from(number)));
            }
        }
    }
    let down = pow2(top.wrapping_sub(BITS).wrapping_sub(SHARES.1));
    for (out, &sum) in query.iter_mut().zip(&sums) {
        *out = single(double(sum) * down);
    }
}

/// The cosine and sine by which each position turns each pair of numbers.
#[derive(Debug)]
pub(super) struct Angles(Vec<[(f32, f32); HALF]>);

/// What the slowest of the pairs turns by, in powers of two: a million.
const SLOWEST: f64 = 19.931_568_569_324_174;

impl Angles {
    pub(super) fn new(positions: usize) -> Self {
        let pairs = count(HALF);
        let steps: [f64; HALF] = std::array::from_fn(|pair| exp2(-SLOWEST * count(pair) / pairs));
        Self(
            (0..positions)
                .into_par_iter()
                .map(|position| {
                    steps.map(|step| {
                        let (sin, cos) = sin_cos(count(position) * step);
                        (single(cos), single(sin))
                    })
                })
                .collect(),
        )
    }

    pub(super) const fn positions(&self) -> usize {
        self.0.len()
    }

    /// The cosines and sines of the first `positions`.
    #[cfg(gpu)]
    pub(super) fn first(&self, positions: usize) -> Vec<f32> {
        let angles = self.0.iter().take(positions).flatten();
        angles.flat_map(|&pair| <[f32; 2]>::from(pair)).collect()
    }

    /// Turns a head's row as its token's `position` says. The products are exact
    /// in binary64.
    fn turn(&self, position: usize, row: &mut [f32]) {
        let Some(angles) = self.0.get(position) else {
            return;
        };
        let (first, second) = row.split_at_mut(HALF);
        for ((a, b), &(cos, sin)) in first.iter_mut().zip(second).zip(angles) {
            let (x, y) = (f64::from(*a), f64::from(*b));
            let (cos, sin) = (f64::from(cos), f64::from(sin));
            *a = single(x * cos - y * sin);
            *b = single(y * cos + x * sin);
        }
    }
}
