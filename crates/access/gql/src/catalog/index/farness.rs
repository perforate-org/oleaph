//! How far a vector is that an index tells the score of.
//!
//! The score is the greater the nearer the vector is:
//!
//! - By the angle, it is the cosine, and the vector is so much less than 1 away.
//! - By the dot product, it is that, and the vector is less than zero away.
//! - By how far they are apart, it is `1 / (1 + d²)`.

#![expect(
    clippy::float_arithmetic,
    reason = "how near a vector is, is a fraction"
)]

use oleaph_data::Likeness;

/// How much of how near a vector is rounding may lose, as an index works with numbers of
/// 24 bits.
const ROUNDED: f64 = 1e-6;

/// The score of a vector that is `near` another by what `likeness` compares of them: their
/// dot product, or the square of how far they are apart, less than zero.
#[must_use]
pub fn score_of(likeness: Likeness, near: f64) -> f64 {
    match likeness {
        Likeness::Cosine | Likeness::Dot => near,
        Likeness::Euclidean => (1.0 - near).recip(),
    }
}

/// How far a vector is that an index gives the `score`.
pub(crate) fn distance(likeness: Likeness, score: f64) -> f64 {
    match likeness {
        Likeness::Cosine => 1.0 - score,
        Likeness::Dot => -score,
        Likeness::Euclidean => (score.recip() - 1.0).max(0.0).sqrt(),
    }
}

/// How far a vector is at least that an index has after one that it gives the `score`. An
/// index tells how near a vector is but for what rounding loses, and so two that are about as
/// far may come either way.
pub(crate) fn from_there_on(likeness: Likeness, score: f64) -> f64 {
    let distance = distance(likeness, score);
    match likeness {
        Likeness::Cosine => distance - ROUNDED,
        Likeness::Dot | Likeness::Euclidean => ROUNDED.mul_add(-distance.abs(), distance),
    }
}

#[cfg(test)]
mod tests {
    use oleaph_data::Likeness;

    use super::{distance, from_there_on, score_of};

    #[test]
    fn what_comes_later_is_no_nearer_but_for_rounding() {
        for (likeness, score, least) in [
            (Likeness::Cosine, 0.25, 0.749_999),
            (Likeness::Cosine, 1.0, -0.000_001),
            (Likeness::Dot, 11.0, -11.000_011),
            (Likeness::Dot, -11.0, 10.999_989),
            (Likeness::Euclidean, 0.1, 2.999_997),
            (Likeness::Euclidean, 1.0, 0.0),
        ] {
            let told = from_there_on(likeness, score);
            assert!((told - least).abs() < 1e-9, "{likeness:?}: {told}");
        }
    }

    #[test]
    fn a_score_says_how_far_a_vector_is() {
        for (likeness, near, score, far) in [
            (Likeness::Cosine, 0.25, 0.25, 0.75),
            (Likeness::Dot, 11.0, 11.0, -11.0),
            (Likeness::Euclidean, -9.0, 0.1, 3.0),
            (Likeness::Euclidean, 0.0, 1.0, 0.0),
        ] {
            let told = score_of(likeness, near);
            assert!((told - score).abs() < 1e-12, "{likeness:?}: {told}");
            assert!((distance(likeness, told) - far).abs() < 1e-12);
        }
    }
}
