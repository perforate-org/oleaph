//! The field of 256 elements, which the bytes of a share are in, and the
//! polynomials over it.

/// `x^8 + x^4 + x^3 + x + 1` without its first term: what `x^8` is.
const REST: u8 = 0x1b;

/// `a` times `b`, in the same steps whatever they are.
pub(crate) const fn times(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0;
    let mut bits = u8::BITS;
    while let Some(left) = bits.checked_sub(1) {
        product ^= a & (b & 1).wrapping_neg();
        a = (a << 1) ^ (REST & (a >> 7).wrapping_neg());
        b >>= 1;
        bits = left;
    }
    product
}

/// What `a` times is 1; 0 for 0. It is `a^254`.
const fn inverse(a: u8) -> u8 {
    let mut power = a;
    let mut inverse = 1;
    let mut doublings = 7_u32;
    while let Some(left) = doublings.checked_sub(1) {
        power = times(power, power);
        inverse = times(inverse, power);
        doublings = left;
    }
    inverse
}

/// How much the value of a polynomial at `x` counts for its value at `at`, of
/// those at each of `xs`, which are not alike and as many as the polynomial
/// has coefficients.
pub(crate) fn weight(xs: &[u8], x: u8, at: u8) -> u8 {
    xs.iter()
        .filter(|&&other| other != x)
        .fold(1, |weight, &other| {
            times(weight, times(at ^ other, inverse(x ^ other)))
        })
}

/// Adds `factor` times each of `terms` to each of `sums`.
pub(crate) fn add_times(sums: &mut [u8], terms: &[u8], factor: u8) {
    for (sum, term) in sums.iter_mut().zip(terms) {
        *sum ^= times(factor, *term);
    }
}

#[cfg(test)]
mod tests {
    use super::{inverse, times, weight};

    #[test]
    fn products_are_those_of_the_field() {
        // FIPS 197, section 4.2.
        assert_eq!(times(0x57, 0x83), 0xc1);
        assert_eq!(times(0x57, 0x13), 0xfe);
        assert_eq!(times(0, 0x13), 0);
    }

    #[test]
    fn every_byte_but_0_has_an_inverse() {
        assert_eq!(inverse(0), 0);
        for a in 1..=u8::MAX {
            assert_eq!(times(a, inverse(a)), 1, "{a}");
        }
    }

    /// Of a line through 7 at 0, whose slope is 9.
    #[test]
    fn two_values_of_a_line_make_the_others() {
        let line = |x| 7 ^ times(9, x);
        for at in 0..=u8::MAX {
            let xs = [3, 200];
            let made = xs
                .iter()
                .fold(0, |sum, &x| sum ^ times(weight(&xs, x, at), line(x)));
            assert_eq!(made, line(at));
        }
    }
}
