//! Scores of a sorted set: floating point numbers written as eight bytes
//! that sort as the numbers do, so a set's members are kept in score order
//! by their keys alone.

use std::cmp::Ordering;

/// The sign bit of an IEEE 754 double.
const SIGN: u64 = 1 << 63;

/// A member's score: any double but NaN, with `-0` taken as `0`.
///
/// ```
/// use oleaph_storage::Score;
///
/// let low = Score::new(-1.5).unwrap();
/// let high = Score::new(2.0).unwrap();
/// assert!(low.encode() < high.encode());
/// assert_eq!(Score::decode(&high.encode()), Some(high));
/// assert_eq!(Score::new(f64::NAN), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Score(f64);

impl Score {
    /// The score `value`, or `None` for NaN.
    #[must_use]
    pub fn new(value: f64) -> Option<Self> {
        if value.is_nan() {
            return None;
        }
        // Both zeros are one score, as they are one number.
        Some(Self(if value == 0.0 { 0.0 } else { value }))
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }

    /// The score `by` more, or `None` when the sum is NaN: infinities
    /// of opposite signs.
    #[must_use]
    #[expect(
        clippy::float_arithmetic,
        reason = "scores are doubles, summed as Redis sums them"
    )]
    pub fn plus(self, by: Self) -> Option<Self> {
        Self::new(self.0 + by.0)
    }

    /// Eight bytes that sort as the scores do: a positive score with its
    /// sign bit set, a negative one with every bit flipped.
    #[must_use]
    pub const fn encode(self) -> [u8; 8] {
        let bits = self.0.to_bits();
        // Flip the sign bit of a positive score, every bit of a negative.
        let flipped = if bits & SIGN == 0 { SIGN } else { u64::MAX };
        (bits ^ flipped).to_be_bytes()
    }

    /// The score [`Score::encode`] wrote as `bytes`, or `None` when they
    /// are not eight bytes or encode NaN.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let bytes: [u8; 8] = bytes.try_into().ok()?;
        let ordered = u64::from_be_bytes(bytes);
        let bits = if ordered & SIGN == 0 {
            !ordered
        } else {
            ordered & !SIGN
        };
        let score = Self::new(f64::from_bits(bits))?;
        // Only one encoding per score: not the one of -0.
        (score.encode() == bytes).then_some(score)
    }
}

impl Eq for Score {}

impl PartialOrd for Score {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// No NaN, so the numbers are totally ordered.
impl Ord for Score {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::Score;

    fn score() -> impl Strategy<Value = Score> {
        prop_oneof![
            any::<f64>().prop_filter_map("not NaN", Score::new),
            Just(Score::new(f64::INFINITY).unwrap()),
            Just(Score::new(f64::NEG_INFINITY).unwrap()),
            Just(Score::new(-0.0).unwrap()),
        ]
    }

    #[test]
    fn zeros_are_one_score() {
        assert_eq!(Score::new(-0.0), Score::new(0.0));
        assert_eq!(
            Score::new(-0.0).unwrap().encode(),
            Score::new(0.0).unwrap().encode()
        );
        // What -0 would encode as, were it kept: no score decodes from it.
        assert_eq!(Score::decode(&(!(-0.0_f64).to_bits()).to_be_bytes()), None);
    }

    #[test]
    fn opposite_infinities_add_to_nothing() {
        let up = Score::new(f64::INFINITY).unwrap();
        let down = Score::new(f64::NEG_INFINITY).unwrap();
        assert_eq!(up.plus(down), None);
        assert_eq!(up.plus(up), Some(up));
    }

    proptest! {
        #[test]
        fn encodings_sort_as_scores_do(one in score(), other in score()) {
            prop_assert_eq!(one.encode().cmp(&other.encode()), one.cmp(&other));
            prop_assert_eq!(one.encode() == other.encode(), one == other);
        }

        #[test]
        fn scores_come_back(one in score()) {
            prop_assert_eq!(Score::decode(&one.encode()), Some(one));
        }

        #[test]
        fn decoding_any_bytes_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..10)) {
            if let Some(score) = Score::decode(&bytes) {
                let encoded = score.encode();
                prop_assert_eq!(encoded.as_slice(), bytes.as_slice());
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::Score;

    /// Every score comes back from its encoding.
    #[kani::proof]
    fn scores_come_back() {
        let value: f64 = kani::any();
        if let Some(score) = Score::new(value) {
            assert!(Score::decode(&score.encode()) == Some(score));
        }
    }

    /// Encodings sort as the scores do.
    #[kani::proof]
    fn encodings_keep_the_order() {
        let (one, other): (f64, f64) = (kani::any(), kani::any());
        if let (Some(one), Some(other)) = (Score::new(one), Score::new(other)) {
            assert!(one.encode().cmp(&other.encode()) == one.cmp(&other));
        }
    }

    /// Any eight bytes decode to a score that encodes as them, or none.
    #[kani::proof]
    fn decoding_is_total() {
        let bytes: [u8; 8] = kani::any();
        if let Some(score) = Score::decode(&bytes) {
            assert!(score.encode() == bytes);
        }
    }
}
