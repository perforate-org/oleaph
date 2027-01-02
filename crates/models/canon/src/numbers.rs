//! Functions made of single IEEE 754 operations in a fixed order. No libm: its
//! last bit differs from one system to the next. Rust never fuses `a * b + c`
//! by itself.

use std::f64::consts::{FRAC_PI_2, LN_2, LOG2_E, SQRT_2};

/// Adding it rounds to a whole number, ties to even: 1.5 * 2^52.
const SHIFT: f64 = 6_755_399_441_055_744.0;

/// The bits of a binary64 number below its exponent.
const FRACTION: u64 = 0x000f_ffff_ffff_ffff;

/// `whole` in binary64: exactly, below 2^53.
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "no conversion but a cast takes 64 bits, and callers stay below 2^53"
)]
#[inline]
pub(crate) const fn double(whole: i64) -> f64 {
    whole as f64
}

/// `length` in binary64.
pub(crate) fn count(length: usize) -> f64 {
    i64::try_from(length).map_or(f64::INFINITY, double)
}

/// `x` rounded to binary32, ties to even.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "a cast is the one IEEE 754 operation that is meant"
)]
#[inline]
pub(crate) const fn single(x: f64) -> f32 {
    x as f32
}

/// `x` rounded to a whole number, ties to even, for `|x| < 2^51`.
#[inline]
pub(crate) const fn nearest(x: f64) -> i64 {
    (x + SHIFT)
        .to_bits()
        .wrapping_sub(SHIFT.to_bits())
        .cast_signed()
}

/// The low half of `whole`: all of it, where it takes no more than 32 bits.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "loops over it are only vectorised with a cast, and callers stay below 2^31"
)]
#[inline]
pub(crate) const fn low(whole: i64) -> i32 {
    whole as i32
}

/// `2^k`, for `-1022 <= k <= 1023`.
#[inline]
pub(crate) const fn pow2(k: i32) -> f64 {
    // Widened by hand: `From` is not for constant functions.
    let [low, high, ..] = k.wrapping_add(1023).to_le_bytes();
    f64::from_bits(u64::from_le_bytes([low, high, 0, 0, 0, 0, 0, 0]) << 52)
}

/// `ln(2)^n / n!`, multiplied and divided in that order.
const fn term(n: f64) -> f64 {
    if n < 0.5 {
        1.0
    } else {
        term(n - 1.0) * LN_2 / n
    }
}

/// The terms of `2^f`, from the last.
const TERMS: [f64; 14] = [
    term(13.0),
    term(12.0),
    term(11.0),
    term(10.0),
    term(9.0),
    term(8.0),
    term(7.0),
    term(6.0),
    term(5.0),
    term(4.0),
    term(3.0),
    term(2.0),
    term(1.0),
    term(0.0),
];

/// `2^t`, with `t` held within `[-1000, 1000]`.
#[inline]
pub(crate) fn exp2(t: f64) -> f64 {
    let held = t.clamp(-1000.0, 1000.0);
    let whole = (held + SHIFT) - SHIFT;
    let rest = held - whole;
    let [first, others @ ..] = TERMS;
    let sum = others.iter().fold(first, |sum, term| sum * rest + term);
    sum * pow2(low(nearest(held)))
}

/// `e^x`.
#[inline]
pub(crate) fn exp(x: f64) -> f64 {
    exp2(x * LOG2_E)
}

/// What the terms of the logarithm are divided by, from the last.
const ODD: [f64; 13] = [
    25.0, 23.0, 21.0, 19.0, 17.0, 15.0, 13.0, 11.0, 9.0, 7.0, 5.0, 3.0, 1.0,
];

/// The natural logarithm of a positive normal number.
pub(crate) fn ln(x: f64) -> f64 {
    let bits = x.to_bits();
    let exponent = (bits >> 52).cast_signed().wrapping_sub(1023);
    let fraction = f64::from_bits((bits & FRACTION).wrapping_add(1023 << 52));
    let (fraction, exponent) = if fraction > SQRT_2 {
        (fraction * 0.5, exponent.wrapping_add(1))
    } else {
        (fraction, exponent)
    };
    let z = (fraction - 1.0) / (fraction + 1.0);
    let square = z * z;
    let sum = ODD.iter().fold(0.0, |sum, odd| sum * square + 1.0 / odd);
    2.0 * z * sum + double(exponent) * LN_2
}

/// Half a turn's half in two parts: a count of them times the first is exact.
const QUARTER: (f64, f64) = (1.570_796_326_734_125_6, 6.077_100_506_506_192e-11);

/// The sine and cosine of `x`, for `0 <= x < 2^20`.
pub(crate) fn sin_cos(x: f64) -> (f64, f64) {
    let quarters = (x / FRAC_PI_2 + 0.5).floor();
    let rest = (x - quarters * QUARTER.0) - quarters * QUARTER.1;
    let square = rest * rest;
    let terms = [10.0, 9.0, 8.0, 7.0, 6.0, 5.0, 4.0, 3.0, 2.0, 1.0];
    let (s, c) = terms.iter().fold((0.0, 0.0), |(s, c), n| {
        let even = 2.0 * n;
        (
            (1.0 + s) * (-square / (even * (even + 1.0))),
            (1.0 + c) * (-square / (even * (even - 1.0))),
        )
    });
    let (sin, cos) = (rest + rest * s, 1.0 + c);
    match nearest(quarters) & 3 {
        0 => (sin, cos),
        1 => (cos, -sin),
        2 => (-sin, -cos),
        _ => (-cos, sin),
    }
}

/// `x / (1 + e^-x)`, rounded to binary32 once.
#[inline]
pub(crate) fn silu(x: f32) -> f32 {
    let wide = f64::from(x);
    single(wide / (1.0 + exp(-wide)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every function, over its range, in one number: another bit anywhere
    /// gives another answer on that machine.
    #[test]
    fn the_functions_give_the_bits_that_they_always_gave() {
        let mut all = 0_u64;
        let mut take = |x: f64| all = all.rotate_left(5) ^ x.to_bits().wrapping_mul(0x9e37_79b9);
        for i in 0..20_000_i64 {
            let x = double(i);
            take(exp2(x * 0.11 - 1100.0));
            take(ln(pow2(low(i % 2000) - 1000) * (1.0 + x / 20_000.0)));
            let (sin, cos) = sin_cos(x * 52.4);
            take(sin);
            take(cos);
            take(f64::from(silu(single(x * 0.01 - 100.0))));
        }
        assert_eq!(
            all, 9_498_622_810_793_070_278,
            "the bits of a function changed"
        );
    }

    #[test]
    fn the_functions_are_close_to_the_real_ones() {
        let close = |ours: f64, theirs: f64, scale: f64| {
            assert!(
                (ours - theirs).abs() <= 4e-15 * scale,
                "{ours} is not {theirs}"
            );
        };
        for i in 0..5_000_i64 {
            let x = double(i);
            let power = x * 0.02 - 50.0;
            close(exp2(power), power.exp2(), power.exp2());
            close(exp(power), power.exp(), 20.0 * power.exp());
            close(ln(x + 0.5), (x + 0.5).ln(), 10.0);
            let (sin, cos) = sin_cos(x * 0.7);
            close(sin, (x * 0.7).sin(), 300.0);
            close(cos, (x * 0.7).cos(), 300.0);
        }
        // One and the same number, whichever half of the range it counts to.
        assert_eq!(ln(SQRT_2).to_bits(), 0x3fd6_2e42_fefa_39f1);
        assert_eq!(nearest(2.5), 2);
        assert_eq!(nearest(-3.5), -4);
        assert_eq!(pow2(-1022).to_bits(), f64::MIN_POSITIVE.to_bits());
        assert_eq!(pow2(1023).to_bits(), 2_f64.powi(1023).to_bits());
    }
}
