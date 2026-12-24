//! A secret in shares, any few of which give it back (Shamir, 1979).
//!
//! Each byte of the secret is where a polynomial over GF(2^8) crosses zero.
//! Its other coefficients are random, and a share holds the polynomial's
//! value at the share's number. One share too few says nothing at all of
//! the secret, whatever it is looked at with.

use std::str::FromStr;

use aws_lc_rs::rand;
use zeroize::Zeroizing;

use crate::Unsealable;

/// How many shares a secret comes in, and how many of them give it back.
///
/// ```
/// use oleaph_seal::Split;
///
/// assert!("2/3".parse::<Split>().is_ok());
/// assert!("1/3".parse::<Split>().is_err(), "that is a copy, not a share");
/// assert!("4/3".parse::<Split>().is_err());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Split {
    needed: u8,
    all: u8,
}

/// Not `<needed>/<all>`, with 2 needed at least and 16 in all at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not two numbers such as 2/3, from 2 to 16")]
#[non_exhaustive]
pub struct Unsplit;

impl FromStr for Split {
    type Err = Unsplit;

    fn from_str(text: &str) -> Result<Self, Unsplit> {
        let (needed, all) = text.split_once('/').ok_or(Unsplit)?;
        let read = |number: &str| number.parse::<u8>().map_err(|_| Unsplit);
        let (needed, all) = (read(needed)?, read(all)?);
        if (2..=all).contains(&needed) && all <= 16 {
            Ok(Self { needed, all })
        } else {
            Err(Unsplit)
        }
    }
}

impl Split {
    /// How many shares give the secret back.
    pub(crate) const fn needed(self) -> u8 {
        self.needed
    }
}

/// One share: its number, from 1 on, and its bytes.
pub(crate) type Share<const N: usize> = (u8, Zeroizing<[u8; N]>);

/// `secret` in the shares of `split`.
pub(crate) fn split<const N: usize>(
    secret: &[u8; N],
    split: Split,
) -> Result<Vec<Share<N>>, Unsealable> {
    // The coefficients of the polynomials, the highest first.
    let mut coefficients = Vec::new();
    for _ in 1..split.needed {
        let mut random = Zeroizing::new([0; N]);
        rand::fill(&mut *random).map_err(|_| Unsealable)?;
        coefficients.push(random);
    }
    coefficients.push(Zeroizing::new(*secret));
    let shares = (1..=split.all).map(|number| {
        let mut values = Zeroizing::new([0; N]);
        for each in &coefficients {
            for (value, coefficient) in values.iter_mut().zip(each.iter()) {
                *value = times(*value, number) ^ coefficient;
            }
        }
        (number, values)
    });
    Ok(shares.collect())
}

/// The secret that `shares` give back: as many as are needed, no two with
/// the same number. Others give something else.
pub(crate) fn join<const N: usize>(shares: &[Share<N>]) -> Zeroizing<[u8; N]> {
    let mut secret = Zeroizing::new([0; N]);
    for (number, values) in shares {
        let others = shares.iter().map(|(other, _)| other);
        let weight = others
            .filter(|other| *other != number)
            .fold(1, |weight, other| {
                times(weight, times(*other, inverse(other ^ number)))
            });
        for (byte, value) in secret.iter_mut().zip(values.iter()) {
            *byte ^= times(*value, weight);
        }
    }
    secret
}

/// The product of `one` and `other` in GF(2^8), modulo
/// x^8 + x^4 + x^3 + x + 1. Takes as long whatever they are.
fn times(one: u8, other: u8) -> u8 {
    (0..8_u32).rev().fold(0, |product: u8, bit| {
        let doubled = (product << 1) ^ (0x1b & all_if(product >> 7));
        doubled ^ (one & all_if(other >> bit & 1))
    })
}

/// Every bit set if `bit` is 1, and none if it is 0.
const fn all_if(bit: u8) -> u8 {
    0_u8.wrapping_sub(bit)
}

/// What gives 1 times `value`: its power 254. That of 0 is 0.
fn inverse(value: u8) -> u8 {
    // 254 = 2 + 4 + … + 128.
    let (_, inverse) = (0..7).fold((value, 1), |(power, product), _| {
        let square = times(power, power);
        (square, times(product, square))
    });
    inverse
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Split, Unsplit, inverse, join, split, times};

    const BITS: [u8; 8] = [1, 2, 4, 8, 16, 32, 64, 128];

    /// That products are linear on both sides makes what holds of the
    /// single bits hold of every byte.
    #[test]
    fn bytes_are_a_field() {
        for one in 0..=255 {
            assert_eq!(times(one, 1), one);
            assert_eq!(times(one, inverse(one)), u8::from(one != 0));
            for other in 0..=255 {
                assert_eq!(times(one, other), times(other, one));
                let sums = BITS.map(|bit| times(one, other) ^ times(one, bit));
                assert_eq!(BITS.map(|bit| times(one, other ^ bit)), sums);
            }
        }
        for one in BITS {
            for other in BITS {
                let last = BITS.map(|third| times(one, times(other, third)));
                assert_eq!(BITS.map(|third| times(times(one, other), third)), last);
            }
        }
        assert_eq!(times(0x57, 0x83), 0xc1, "the example of FIPS 197");
    }

    #[test]
    fn a_split_needs_two_of_sixteen_at_most() {
        for split in ["2/2", "2/3", "16/16"] {
            assert!(split.parse::<Split>().is_ok(), "{split}");
        }
        for wrong in ["", "2", "1/2", "0/0", "3/2", "2/17", "2/3/4", "a/b"] {
            assert_eq!(wrong.parse::<Split>(), Err(Unsplit), "{wrong}");
        }
    }

    proptest! {
        #[test]
        fn as_many_shares_as_needed_give_the_secret_back_whichever_they_are(
            secret in any::<[u8; 32]>(),
            (needed, all) in (2_u8..=5).prop_flat_map(|needed| (Just(needed), needed..=7)),
            from in any::<prop::sample::Index>(),
        ) {
            let mut shares = split(&secret, Split { needed, all }).unwrap();
            prop_assert_eq!(shares.len(), usize::from(all));
            let from = from.index(shares.len());
            shares.rotate_left(from);
            shares.truncate(needed.into());
            prop_assert_eq!(*join(&shares), secret);
            let _last = shares.pop();
            prop_assert_ne!(*join(&shares), secret);
        }
    }
}
