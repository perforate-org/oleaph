//! Ways to compute one and the same whole number.
//!
//! For a row `w` and an input `x`, both of 23 bits, it is
//! `sum((w x - low(w) low(x)) / 2^8)`: the product of the two lowest bytes is
//! left out *by definition*, as in Canonifier. It stays below `2^36` times the
//! number of columns, and so below `2^53`.

#[cfg(target_arch = "x86_64")]
mod x86;

use super::{Input, Row};

/// A way to compute the sums.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Kernel {
    /// Plain Rust, on every machine.
    Plain,
    /// With the vectors of this machine's processor.
    #[cfg(target_arch = "x86_64")]
    Vectors(x86::Vectors),
}

/// The products that a sum of 32 bits holds, each at most `2^21`.
const HELD: usize = 512;

impl Kernel {
    /// Those that this machine can run, the fastest first.
    pub(crate) fn all() -> impl Iterator<Item = Self> {
        #[cfg(target_arch = "x86_64")]
        let vectors = x86::Vectors::all().map(Self::Vectors);
        #[cfg(not(target_arch = "x86_64"))]
        let vectors = std::iter::empty();
        vectors.chain([Self::Plain])
    }

    /// The sum of `row` with each of `inputs`, which are as long.
    pub(super) fn sums(self, row: Row<'_>, inputs: &[Input<'_>], sums: &mut [i64]) {
        match self {
            Self::Plain => {
                for (sum, &input) in sums.iter_mut().zip(inputs) {
                    *sum = plain(row, input);
                }
            }
            #[cfg(target_arch = "x86_64")]
            Self::Vectors(vectors) => vectors.sums(row, inputs, sums),
        }
    }
}

/// The sum, from those of each byte of the weights with the high part of the
/// input, and of the weights' two first bytes with its low part.
const fn together([first, second, third, lows]: [i64; 4]) -> i64 {
    (first << 16)
        .wrapping_add(second << 8)
        .wrapping_add(third)
        .wrapping_add(lows)
}

/// The sum in plain Rust, whose loop the compiler vectorises: nothing wraps,
/// but it would have to check.
fn plain(row: Row<'_>, input: Input<'_>) -> i64 {
    let parts = row.parts(HELD).enumerate().map(|(at, Row(planes))| {
        let [first, second, third] = planes;
        let Input([high, low]) = input.part(HELD, at);
        let bytes = first.iter().zip(second).zip(third);
        let sums = bytes.zip(high.iter().zip(low)).fold(
            [0_i32; 4],
            |[firsts, seconds, thirds, lows], (((&a, &b), &c), (&high, &low))| {
                let (a, b) = (i16::from(a), i16::from(b));
                let both = (a << 8).wrapping_add(b);
                [
                    firsts.wrapping_add(product(a, high)),
                    seconds.wrapping_add(product(b, high)),
                    thirds.wrapping_add(product(i16::from(c), high)),
                    lows.wrapping_add(product(both, low)),
                ]
            },
        );
        together(sums.map(i64::from))
    });
    parts.fold(0, i64::wrapping_add)
}

fn product(a: i16, b: i16) -> i32 {
    i32::from(a).wrapping_mul(i32::from(b))
}

#[cfg(test)]
#[expect(
    clippy::arithmetic_side_effects,
    clippy::integer_division,
    reason = "a test that overflows fails"
)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::digits::{Inputs, Weights};

    /// The definition, word for word.
    fn defined(Row([first, second, third]): Row<'_>, Input([highs, lows]): Input<'_>) -> i64 {
        let sum: i64 = (0..first.len())
            .map(|i| {
                let low = i64::from(third[i]);
                let w = (i64::from(first[i]) << 16) + (i64::from(second[i]) << 8) + low;
                let x = (i64::from(highs[i]) << 8) + i64::from(lows[i]);
                w * x - low * i64::from(lows[i])
            })
            .sum();
        assert_eq!(sum % 256, 0);
        sum / 256
    }

    fn all_say_the_same(w: &[f32], x: &[f32]) {
        let cols = w.len();
        let weights = Weights::new(1, cols, |_, row| row.copy_from_slice(w));
        let inputs = Inputs::new(x, cols);
        let rows = inputs.rows(cols);
        let row = Row::of(&weights.planes, cols);
        let right: Vec<_> = rows.iter().map(|&input| defined(row, input)).collect();
        for kernel in Kernel::all() {
            let mut sums = vec![1; rows.len()];
            kernel.sums(row, &rows, &mut sums);
            assert_eq!(sums, right, "{kernel:?} with {cols} columns");
        }
    }

    /// The largest sums there are, at lengths around that of every vector and
    /// of what a lane of 32 bits holds.
    #[test]
    fn the_largest_sums_are_right() {
        // Weights whose middle byte is -128 have the largest products.
        let most = [
            1.0,
            -1.0,
            0.999_999_94,
            -0.999_999_94,
            0.984_375 - 0.007_812_5,
        ];
        for cols in [1, 15, 16, 31, 33, 64, 511, 513, 4095, 4096, 4128, 12_288] {
            for (w, x) in most.iter().flat_map(|w| most.map(|x| (*w, x))) {
                all_say_the_same(&vec![w; cols], &vec![x; cols * 5]);
            }
        }
    }

    proptest! {
        #[test]
        fn every_kernel_gives_the_sum_that_is_defined(
            cols in 1_usize..700,
            inputs in 1_usize..7,
            numbers in prop::collection::vec((-1_f32..1.0, 0_i32..40), 8 * 700),
        ) {
            let numbers: Vec<f32> = numbers.iter().map(|&(x, e)| x * 2_f32.powi(-e)).collect();
            let (w, x) = numbers.split_at(700);
            all_say_the_same(&w[..cols], &x[..cols * inputs]);
        }
    }
}
