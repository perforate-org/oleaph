//! Brings rows to a mean square of one.

use rayon::prelude::*;

use crate::{
    digits::{exponent, whole},
    numbers::{count, double, pow2, single},
};

/// What is added to a mean before its root is taken.
const EPSILON: f64 = 1e-6;
/// The bits below a row's largest magnitude, where squares are summed.
const BITS: i32 = 24;

/// A factor for each number of a row that was brought to a mean square of one.
#[derive(Debug)]
pub(super) struct Norm(Vec<f32>);

impl Norm {
    pub(super) const fn new(factors: Vec<f32>) -> Self {
        Self(factors)
    }

    pub(super) const fn length(&self) -> usize {
        self.0.len()
    }

    #[cfg(gpu)]
    pub(super) fn factors(&self) -> &[f32] {
        &self.0
    }

    /// The rows of `x`, each scaled.
    pub(super) fn scaled(&self, x: &[f32]) -> Vec<f32> {
        let mut rows = x.to_vec();
        rows.par_chunks_exact_mut(self.0.len().max(1))
            .for_each(|row| self.scale_one(row));
        rows
    }

    /// Scales `row`. Its squares are summed as whole numbers.
    pub(super) fn scale_one(&self, row: &mut [f32]) {
        let exponent = exponent(row);
        let up = pow2(BITS.wrapping_sub(exponent));
        let sum = row
            .iter()
            .map(|&x| i64::from(whole(x, up)))
            .fold(0_i64, |sum, x| sum.wrapping_add(x.wrapping_mul(x)));
        let down = pow2(exponent.wrapping_sub(BITS).wrapping_mul(2));
        let mean = double(sum) * down / count(row.len());
        let factor = 1.0 / (mean + EPSILON).sqrt();
        for (x, own) in row.iter_mut().zip(&self.0) {
            *x = single(f64::from(*x) * factor) * own;
        }
    }
}
