//! Rows of numbers as whole numbers of 23 bits with one power of two for the
//! whole row, and the sums of their products.

mod kernel;

use rayon::prelude::*;

pub(crate) use kernel::Kernel;

use crate::numbers::{double, low, nearest, pow2, single};

/// The bits below a row's largest magnitude: `|q| <= 2^22`.
pub(crate) const BITS: i32 = 22;

/// How many rows of a matrix one task computes.
const TASK: usize = 32;

/// The `e` with `2^(e-1) <= m < 2^e` for the largest magnitude `m` of `row`, at
/// least -126; 0 for a row of zeros.
pub(crate) fn exponent(row: &[f32]) -> i32 {
    let most = row
        .iter()
        .fold(0_u32, |most, x| most.max(x.to_bits() & 0x7fff_ffff));
    if most == 0 {
        0
    } else {
        (most >> 23).cast_signed().wrapping_sub(126).max(-126)
    }
}

/// `x` times the power of two `scale`, which is exact, as a whole number of at
/// most 31 bits.
#[inline]
pub(crate) fn whole(x: f32, scale: f64) -> i32 {
    low(nearest(f64::from(x) * scale))
}

/// What brings a row of `exponent` to whole numbers of 23 bits.
pub(crate) const fn scale(exponent: i32) -> f64 {
    pow2(BITS.wrapping_sub(exponent))
}

/// `q = 2^8 high + low` with `-128 <= low < 128` and `|high| <= 2^14`.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "both halves fit, and only with casts is the loop over them vectorised"
)]
#[inline]
const fn split(q: i32) -> (i16, i16) {
    let high = q.wrapping_add(128) >> 8;
    (high as i16, q.wrapping_sub(high << 8) as i16)
}

/// The low byte of `digit`, which is all of it.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "a digit fits in a byte"
)]
#[inline]
const fn byte(digit: i16) -> i8 {
    digit as i8
}

/// A row of weights, the three bytes of each apart: a weight is
/// `2^16 first + 2^8 second + third`.
#[derive(Debug, Clone, Copy)]
struct Row<'a>([&'a [i8]; 3]);

/// A row that a matrix is multiplied with, both parts of each number apart: a
/// number is `2^8 high + low`.
#[derive(Debug, Clone, Copy)]
struct Input<'a>([&'a [i16]; 2]);

/// A matrix of weights, three bytes each.
#[derive(Debug)]
pub(crate) struct Weights {
    cols: usize,
    /// For each row, its power of two.
    exponents: Vec<i32>,
    /// For each row, its first bytes, then its second, then its third.
    planes: Vec<i8>,
}

impl Weights {
    /// A matrix of `cols` columns, whose rows `read` gives.
    pub(crate) fn new(rows: usize, cols: usize, read: impl Fn(usize, &mut [f32]) + Sync) -> Self {
        let mut planes = vec![0_i8; rows.saturating_mul(cols).saturating_mul(3)];
        let exponents = planes
            .par_chunks_mut(cols.saturating_mul(3).max(1))
            .enumerate()
            .map_init(
                || vec![0_f32; cols],
                |row, (at, bytes)| {
                    read(at, row);
                    digits(row, bytes)
                },
            )
            .collect();
        Self {
            cols,
            exponents,
            planes,
        }
    }

    /// How many numbers it is multiplied with.
    pub(crate) const fn cols(&self) -> usize {
        self.cols
    }

    /// How many numbers a product has.
    pub(crate) const fn rows(&self) -> usize {
        self.exponents.len()
    }

    /// For each row, its power of two.
    #[cfg(gpu)]
    pub(crate) fn exponents(&self) -> &[i32] {
        &self.exponents
    }

    /// For each row, its first bytes, then its second, then its third.
    #[cfg(gpu)]
    pub(crate) fn planes(&self) -> &[i8] {
        &self.planes
    }

    /// The products with each row of `x`, one after another, with sums as
    /// `kernel` computes them.
    pub(crate) fn times(&self, x: &[f32], kernel: Kernel) -> Vec<f32> {
        let inputs = Inputs::new(x, self.cols);
        let rows = inputs.rows(self.cols);
        let n = rows.len().max(1);
        let bytes = self.cols.saturating_mul(3).max(1);
        let mut by_row = vec![0_f32; self.rows().saturating_mul(n)];
        by_row
            .par_chunks_mut(n.saturating_mul(TASK))
            .zip(self.exponents.par_chunks(TASK))
            .zip(self.planes.par_chunks(bytes.saturating_mul(TASK)))
            .for_each_init(
                || vec![0_i64; n],
                |sums, ((out, exponents), planes)| {
                    let ours = out.chunks_exact_mut(n).zip(exponents);
                    for ((products, &own), weights) in ours.zip(planes.chunks_exact(bytes)) {
                        kernel.sums(Row::of(weights, self.cols), &rows, sums);
                        inputs.scaled(own, sums, products);
                    }
                },
            );
        if n == 1 { by_row } else { turned(&by_row, n) }
    }
}

impl<'a> Row<'a> {
    /// The row of `cols` weights that `planes` holds.
    const fn of(planes: &'a [i8], cols: usize) -> Self {
        let (first, others) = planes.split_at(cols);
        let (second, third) = others.split_at(cols);
        Self([first, second, third])
    }

    /// It, `most` columns at a time.
    fn parts(self, most: usize) -> impl Iterator<Item = Self> {
        let [first, second, third] = self.0.map(|plane| plane.chunks(most));
        let all = first.zip(second).zip(third);
        all.map(|((a, b), c)| Self([a, b, c]))
    }
}

impl Input<'_> {
    /// The part `at` of those of `most` columns.
    fn part(self, most: usize, at: usize) -> Self {
        Self(
            self.0
                .map(|half| half.chunks(most).nth(at).unwrap_or_default()),
        )
    }
}

/// Writes `row` as whole numbers into three planes, and gives its exponent.
fn digits(row: &[f32], planes: &mut [i8]) -> i32 {
    let exponent = exponent(row);
    let scale = scale(exponent);
    let (firsts, others) = planes.split_at_mut(row.len());
    let (seconds, thirds) = others.split_at_mut(row.len());
    let bytes = firsts.iter_mut().zip(seconds).zip(thirds);
    for (&x, ((first, second), third)) in row.iter().zip(bytes) {
        let (high, last) = split(whole(x, scale));
        let (top, middle) = split(i32::from(high));
        *first = byte(top);
        *second = byte(middle);
        *third = byte(last);
    }
    exponent
}

/// `numbers`, rows of `cols`, by column.
fn turned(numbers: &[f32], cols: usize) -> Vec<f32> {
    let rows = numbers.len().checked_div(cols).unwrap_or(0).max(1);
    let mut by_column = vec![0_f32; numbers.len()];
    by_column
        .par_chunks_mut(rows)
        .enumerate()
        .for_each(|(col, out)| {
            let column = numbers.iter().skip(col).step_by(cols);
            for (place, &number) in out.iter_mut().zip(column) {
                *place = number;
            }
        });
    by_column
}

/// What a matrix is multiplied with, a row for each token.
#[derive(Debug)]
struct Inputs {
    exponents: Vec<i32>,
    high: Vec<i16>,
    low: Vec<i16>,
}

impl Inputs {
    fn new(x: &[f32], cols: usize) -> Self {
        let (mut high, mut low) = (vec![0; x.len()], vec![0; x.len()]);
        let places = high.chunks_exact_mut(cols).zip(low.chunks_exact_mut(cols));
        let exponents = x
            .chunks_exact(cols)
            .zip(places)
            .map(|(row, (highs, lows))| {
                let exponent = exponent(row);
                let scale = scale(exponent);
                for ((&number, first), last) in row.iter().zip(highs).zip(lows) {
                    (*first, *last) = split(whole(number, scale));
                }
                exponent
            })
            .collect();
        Self {
            exponents,
            high,
            low,
        }
    }

    /// The `sums` of a row of weights of the exponent `own` with each, in
    /// binary32.
    fn scaled(&self, own: i32, sums: &[i64], out: &mut [f32]) {
        for ((product, &sum), theirs) in out.iter_mut().zip(sums).zip(&self.exponents) {
            // The sum and its scaling are exact: this rounds once.
            let bits = own.wrapping_add(*theirs).wrapping_sub(2 * BITS - 8);
            *product = single(double(sum) * pow2(bits));
        }
    }

    fn rows(&self, cols: usize) -> Vec<Input<'_>> {
        self.high
            .chunks_exact(cols)
            .zip(self.low.chunks_exact(cols))
            .map(|halves| Input(halves.into()))
            .collect()
    }
}
