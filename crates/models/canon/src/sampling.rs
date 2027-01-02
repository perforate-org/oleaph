//! Picks a token. The noise comes from a seed: whoever knows it picks the same.

use sha2::{Digest as _, Sha256};

use crate::{
    Token,
    numbers::{ln, single},
};

/// What all of an answer's noise comes from.
pub type Seed = [u8; 32];

/// How much the noise weighs: a number from 0 on.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Temperature(f32);

impl Temperature {
    /// Takes the likeliest token, whatever the seed.
    pub const NONE: Self = Self(0.0);

    /// `number`, unless it is negative or none.
    #[must_use]
    pub fn new(number: f32) -> Option<Self> {
        // Adding it makes a negative zero positive.
        (number.is_finite() && number >= 0.0).then_some(Self(number + 0.0))
    }
}

/// How the next token is picked among those that may follow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sampling {
    temperature: Temperature,
    seed: Seed,
}

/// The tokens that one hash gives their noise, four bytes each.
const BLOCK: usize = 8;

impl Sampling {
    /// How many [`words`](Self::words) there are.
    #[cfg(gpu)]
    pub(crate) const WORDS: usize = 10;

    /// What a GPU needs to pick the token at `position`: the words that are
    /// hashed for its noise, but for the block's number, and the temperature.
    #[cfg(gpu)]
    pub(crate) fn words(&self, position: u32) -> [u32; Self::WORDS] {
        let Temperature(temperature) = self.temperature;
        let (seed, _) = self.seed.as_chunks::<4>();
        let mut words = [0; Self::WORDS];
        let all = seed.iter().map(|&bytes| u32::from_be_bytes(bytes));
        for (word, own) in words
            .iter_mut()
            .zip(all.chain([position.swap_bytes(), temperature.to_bits()]))
        {
            *word = own;
        }
        words
    }

    /// As likely as the model says at the temperature 1, and the likelier the
    /// lower it is.
    #[must_use]
    pub const fn new(temperature: Temperature, seed: Seed) -> Self {
        Self { temperature, seed }
    }

    /// The token at `position` of a text, by the logits of each: of equals, the
    /// first.
    pub(crate) fn pick(&self, logits: &[f32], position: u32) -> Token {
        if self.temperature == Temperature::NONE {
            return likeliest(logits.iter().copied());
        }
        let Temperature(temperature) = self.temperature;
        let seeded = Sha256::new_with_prefix(self.seed).chain_update(position.to_le_bytes());
        likeliest(
            (0_u32..)
                .zip(logits.chunks(BLOCK))
                .flat_map(|(block, logits)| {
                    let hash: [u8; 32] = seeded
                        .clone()
                        .chain_update(block.to_le_bytes())
                        .finalize()
                        .into();
                    let (words, _) = hash.as_chunks::<4>();
                    let noise: [f32; BLOCK] = std::array::from_fn(|i| {
                        words
                            .get(i)
                            .map_or(0.0, |&word| gumbel(u32::from_le_bytes(word)))
                    });
                    logits
                        .iter()
                        .zip(noise)
                        .map(move |(logit, noise)| logit / temperature + noise)
                }),
        )
    }
}

/// Gumbel noise: the token with the most of logit and noise is each token as
/// often as its share of the likelihood.
fn gumbel(word: u32) -> f32 {
    let between = (f64::from(word) + 0.5) / 4_294_967_296.0;
    single(-ln(-ln(between)))
}

/// The first of the largest of `scores`.
fn likeliest(scores: impl Iterator<Item = f32>) -> Token {
    let (best, _) =
        (0..)
            .zip(scores)
            .fold((0, f32::NEG_INFINITY), |(best, most), (token, score)| {
                if score > most {
                    (token, score)
                } else {
                    (best, most)
                }
            });
    Token::new(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sampling(temperature: f32, seed: u8) -> Sampling {
        Sampling::new(Temperature::new(temperature).unwrap(), [seed; 32])
    }

    #[test]
    fn noise_is_as_it_is_defined() {
        for word in [0, 1, 1 << 31, u32::MAX] {
            let between = (f64::from(word) + 0.5) / 2_f64.powi(32);
            let defined = -(-between.ln()).ln();
            let noise = f64::from(gumbel(word));
            assert!((noise - defined).abs() < 2e-6, "{noise} is not {defined}");
        }
    }

    #[test]
    fn a_token_comes_as_often_as_it_is_likely() {
        // Ten tokens, so that more than one block of noise is used: the last is
        // as likely as the others together at the temperature 1.
        let mut logits = [0.0_f32; 10];
        logits[9] = 9_f32.ln();
        let often = |temperature: f32| {
            (0..4000)
                .filter(|&at| sampling(temperature, 7).pick(&logits, at).number() == 9)
                .count()
        };
        assert!((1880..2120).contains(&often(1.0)), "{}", often(1.0));
        // Squared, 81 against 9.
        assert!((3520..3680).contains(&often(0.5)), "{}", often(0.5));
        assert_eq!(often(0.01), 4000);
    }

    #[test]
    fn the_seed_and_the_position_tell_the_token_and_without_noise_the_first_of_the_best_comes() {
        let logits = [0.0_f32; 1000];
        let picked = sampling(1.0, 1).pick(&logits, 5);
        assert_eq!(picked, Token::new(347));
        assert_ne!(sampling(1.0, 1).pick(&logits, 6), picked);
        assert_ne!(sampling(1.0, 2).pick(&logits, 5), picked);
        assert_eq!(
            sampling(0.0, 1).pick(&[1.0, 3.0, 2.0, 3.0], 5),
            Token::new(1)
        );
        assert_eq!(Temperature::new(-0.0), Some(Temperature::NONE));
        assert!(Temperature::new(-0.1).is_none());
        assert!(Temperature::new(f32::NAN).is_none());
        assert!(Temperature::new(f32::INFINITY).is_none());
    }
}
