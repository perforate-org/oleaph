//! The field of 256 elements that the code counts in: a byte is a
//! polynomial over the field of two, taken modulo x⁸ + x⁴ + x³ + x² + 1.
//! Adding is xor, and x, which is 2, generates every element but 0.
//!
//! Slices are multiplied without tables, by shifts and masks alone, which
//! the compiler turns into vector instructions on every target.

/// What x⁸ is, as x⁸ + x⁴ + x³ + x² + 1 is 0.
const EIGHTH: u8 = 0x1d;

/// How many bytes the loops over slices take at once.
const LANES: usize = 32;

/// `a` times 2.
const fn double(a: u8) -> u8 {
    // All ones when the top bit is set, so that no branch depends on it.
    let carried = 0_u8.wrapping_sub(a >> 7);
    (a << 1) ^ (carried & EIGHTH)
}

/// `a` times `b`.
pub(crate) const fn times(a: u8, b: u8) -> u8 {
    let mut product = 0;
    let mut bit = 8_u32;
    while let Some(next) = bit.checked_sub(1) {
        bit = next;
        let taken = 0_u8.wrapping_sub((b >> bit) & 1);
        product = double(product) ^ (a & taken);
    }
    product
}

/// `a` to the power of `exponent`.
pub(crate) const fn power(a: u8, exponent: u8) -> u8 {
    let mut result = 1;
    let mut bit = 8_u32;
    while let Some(next) = bit.checked_sub(1) {
        bit = next;
        result = times(result, result);
        if (exponent >> bit) & 1 == 1 {
            result = times(result, a);
        }
    }
    result
}

/// What `a` times is 1, or 0 for 0, which nothing is.
pub(crate) const fn inverse(a: u8) -> u8 {
    // The elements but 0 are a group of 255.
    power(a, 254)
}

/// Doubles each byte of `into` `doublings` times, 3 at most, and adds that of
/// `from` at its place. What one holds past the other stays.
pub(crate) fn double_add(into: &mut [u8], from: &[u8], doublings: u8) {
    // A constant in each loop, for the compiler to unroll it.
    match doublings {
        0 => each(into, from, |sum, byte| sum ^ byte),
        1 => each(into, from, |sum, byte| double(sum) ^ byte),
        2 => each(into, from, |sum, byte| double(double(sum)) ^ byte),
        _ => each(into, from, |sum, byte| double(double(double(sum))) ^ byte),
    }
}

/// Doubles each byte of `into`.
pub(crate) fn double_all(into: &mut [u8]) {
    for byte in into {
        *byte = double(*byte);
    }
}

/// Adds to `into`, all zeros, each of `parts` as many times as its factor
/// says. The doublings of all the parts are one: it goes through the bits of
/// the factors from the top, doubling what it has before each.
pub(crate) fn mix(into: &mut [u8], parts: &[(u8, &[u8])]) {
    for bit in (0..8).rev() {
        double_all(into);
        for (factor, part) in parts {
            if (factor >> bit) & 1 == 1 {
                double_add(into, part, 0);
            }
        }
    }
}

/// Adds each byte of `from`, `factor` times, to that of `into` at its place.
pub(crate) fn times_add(into: &mut [u8], from: &[u8], factor: u8) {
    each(into, from, |sum, byte| sum ^ times(byte, factor));
}

/// Sets each byte of `into` to what `make` gives of it and of that of
/// `from` at its place, as far as both go.
#[inline]
fn each(into: &mut [u8], from: &[u8], make: impl Fn(u8, u8) -> u8) {
    let both = into.len().min(from.len());
    let (into, from) = (into.split_at_mut(both).0, from.split_at(both).0);
    let (blocks, rest) = into.as_chunks_mut::<LANES>();
    let (from_blocks, from_rest) = from.as_chunks::<LANES>();
    for (block, bytes) in blocks.iter_mut().zip(from_blocks) {
        for (sum, byte) in block.iter_mut().zip(bytes) {
            *sum = make(*sum, *byte);
        }
    }
    for (sum, byte) in rest.iter_mut().zip(from_rest) {
        *sum = make(*sum, *byte);
    }
}

/// That this is a field, which is what the code rests on.
#[cfg(kani)]
mod proofs {
    use super::{double, inverse, times};

    #[kani::proof]
    fn times_distributes_over_adding() {
        let (a, b, c): (u8, u8, u8) = kani::any();
        assert!(times(a, b ^ c) == times(a, b) ^ times(a, c), "right");
        assert!(times(a ^ b, c) == times(a, c) ^ times(b, c), "left");
    }

    #[kani::proof]
    fn times_commutes_and_two_doubles() {
        let (a, b): (u8, u8) = kani::any();
        assert!(times(a, b) == times(b, a), "commutes");
        assert!(times(a, 1) == a, "one");
        assert!(times(a, 2) == double(a), "two");
    }

    /// Enough for every product of three: `times` distributes, and each
    /// byte is a sum of powers of two.
    #[kani::proof]
    fn times_associates_with_doubling() {
        let (a, b): (u8, u8) = kani::any();
        assert!(times(double(a), b) == double(times(a, b)), "doubling");
    }

    #[kani::proof]
    fn every_byte_but_zero_has_an_inverse() {
        let a: u8 = kani::any();
        assert!(a == 0 || times(a, inverse(a)) == 1, "inverse");
    }
}

#[cfg(test)]
mod tests {
    use super::{double_add, inverse, mix, power, times, times_add};

    /// The product as polynomials, reduced at the end: another way to it.
    fn long(a: u8, b: u8) -> u8 {
        let mut product = 0_u16;
        for bit in 0..8 {
            if b >> bit & 1 == 1 {
                product ^= u16::from(a) << bit;
            }
        }
        for bit in (0..7).rev() {
            if product >> bit >> 8 & 1 == 1 {
                product ^= 0x11d << bit;
            }
        }
        u8::try_from(product).unwrap()
    }

    #[test]
    fn bytes_multiply_as_polynomials_do() {
        for a in 0..=u8::MAX {
            for b in 0..=u8::MAX {
                assert_eq!(times(a, b), long(a, b), "{a} times {b}");
            }
        }
    }

    #[test]
    fn every_byte_but_zero_has_an_inverse() {
        assert_eq!(inverse(0), 0);
        for a in 1..=u8::MAX {
            assert_eq!(times(a, inverse(a)), 1, "{a}");
        }
    }

    #[test]
    fn two_generates_every_byte_but_zero() {
        let mut powers: Vec<u8> = (0..255).map(|exponent| power(2, exponent)).collect();
        assert_eq!(powers.get(..4), Some([1, 2, 4, 8].as_slice()));
        powers.sort_unstable();
        assert!(powers.into_iter().eq(1..=255), "each once");
    }

    #[test]
    fn slices_multiply_a_byte_at_a_time() {
        // Past a whole number of lanes, so both loops run.
        let from: Vec<u8> = (0..=255).chain(0..77).collect();
        let before: Vec<u8> = from.iter().rev().copied().collect();
        for factor in 0..=u8::MAX {
            let mut sums = before.clone();
            times_add(&mut sums, &from, factor);
            for ((sum, was), byte) in sums.iter().zip(&before).zip(&from) {
                assert_eq!(*sum, was ^ long(*byte, factor));
            }
        }
        for (one, other) in [(0, 0), (1, 0x80), (0x53, 0xff), (0xca, 0x1d)] {
            let mut sums = vec![0; from.len()];
            mix(&mut sums, &[(one, &from), (other, &before)]);
            for ((sum, was), byte) in sums.iter().zip(&before).zip(&from) {
                assert_eq!(*sum, long(*byte, one) ^ long(*was, other));
            }
        }
        // The shorter one ends amid other lanes than the longer one.
        let mut partly = before.clone();
        double_add(&mut partly, &from[..40], 0);
        for (at, (sum, was)) in partly.iter().zip(&before).enumerate() {
            assert_eq!(*sum, was ^ if at < 40 { from[at] } else { 0 });
        }
        for doublings in 0..4 {
            let mut sums = before.clone();
            double_add(&mut sums, &from, doublings);
            for ((sum, was), byte) in sums.iter().zip(&before).zip(&from) {
                assert_eq!(*sum, long(*was, 1 << doublings) ^ byte);
            }
        }
    }
}
