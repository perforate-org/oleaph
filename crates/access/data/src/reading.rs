//! What an index that is asked how well nodes go with something reads under
//! their property.

/// What such an index reads under the property that it is of, and so what it is
/// asked with.
///
/// As bytes, `tag u8 | length u16`, big-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "an index can do no more")]
pub enum Reading {
    /// The words of a text.
    Words,
    /// What a text means, as the model of the cluster tells.
    Meaning,
    /// A vector that is there.
    Vector(Shape),
}

/// How much of how near a vector is rounding may lose, as an index works with numbers of
/// 24 bits.
const ROUNDED: f64 = 1e-6;

/// How the vectors of an index are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Shape {
    length: u16,
    likeness: Likeness,
}

/// By what one vector is nearer another than a third is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "an index can do no more")]
pub enum Likeness {
    /// The cosine of the angle between them, however long they are.
    Cosine,
    /// Their dot product.
    Dot,
    /// How far apart they are.
    Euclidean,
}

#[expect(
    clippy::float_arithmetic,
    reason = "how near a vector is, is a fraction"
)]
impl Likeness {
    /// How far a vector is that an index gives the `score`, which is the greater the
    /// nearer it is.
    ///
    /// - By the angle, the score is its cosine, and it is so much less than 1 away.
    /// - By the dot product, that is the score, and it is less than zero away.
    /// - By how far they are apart, the score is `1 / (1 + d²)`.
    #[must_use]
    pub fn distance(self, score: f64) -> f64 {
        match self {
            Self::Cosine => 1.0 - score,
            Self::Dot => -score,
            Self::Euclidean => (score.recip() - 1.0).max(0.0).sqrt(),
        }
    }

    /// How far a vector is at least that an index has after one that it gives the
    /// `score`. An index tells how near a vector is but for what rounding loses, and so
    /// two that are about as far may come either way.
    #[must_use]
    pub fn from_there_on(self, score: f64) -> f64 {
        match self {
            Self::Cosine => self.distance(score) - ROUNDED,
            Self::Dot | Self::Euclidean => {
                let distance = self.distance(score);
                ROUNDED.mul_add(-distance.abs(), distance)
            }
        }
    }

    /// The score of a vector that is `near` another by what is compared of them: their
    /// dot product, or the square of how far they are apart, less than zero.
    #[must_use]
    pub fn score(self, near: f64) -> f64 {
        match self {
            Self::Cosine | Self::Dot => near,
            Self::Euclidean => (1.0 - near).recip(),
        }
    }
}

impl Shape {
    /// How many numbers a vector has at most.
    pub const LONGEST: u16 = 16_000;

    /// That of vectors of `length` numbers; `None` for one that none has.
    #[must_use]
    pub fn new(length: u16, likeness: Likeness) -> Option<Self> {
        (1..=Self::LONGEST)
            .contains(&length)
            .then_some(Self { length, likeness })
    }

    /// How many numbers each has.
    #[must_use]
    pub const fn length(self) -> u16 {
        self.length
    }

    /// By what they are near.
    #[must_use]
    pub const fn likeness(self) -> Likeness {
        self.likeness
    }

    /// `vector` as it is compared, so that the dot product tells how near it is where
    /// the angle counts;
    /// `None` where it is none of these: it has another length, something in it
    /// is no number, or it points nowhere and the angle counts.
    #[must_use]
    #[expect(clippy::float_arithmetic, reason = "a vector is made one long")]
    pub fn fit(self, mut vector: Vec<f32>) -> Option<Vec<f32>> {
        let is_long = vector.len() == usize::from(self.length);
        if !is_long || !vector.iter().all(|one| one.is_finite()) {
            return None;
        }
        if self.likeness == Likeness::Cosine {
            let squares = vector.iter().map(|one| f64::from(*one) * f64::from(*one));
            let long = squares.sum::<f64>().sqrt();
            if long <= 0.0 {
                return None;
            }
            for one in &mut vector {
                *one = narrowed(f64::from(*one) / long);
            }
        }
        Some(vector)
    }
}

/// The `f32` nearest `wide`, as vectors are kept.
#[must_use]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "a vector is kept as numbers of this size"
)]
pub const fn narrowed(wide: f64) -> f32 {
    wide as f32
}

impl Reading {
    /// How many bytes it is.
    pub const SIZE: usize = 3;

    /// It as bytes.
    #[must_use]
    pub const fn to_bytes(self) -> [u8; Self::SIZE] {
        let (tag, length) = match self {
            Self::Words => (0, 0),
            Self::Meaning => (1, 0),
            Self::Vector(Shape { length, likeness }) => match likeness {
                Likeness::Cosine => (2, length),
                Likeness::Dot => (3, length),
                Likeness::Euclidean => (4, length),
            },
        };
        let [high, low] = u16::to_be_bytes(length);
        [tag, high, low]
    }

    /// The one that `bytes` are; `None` when they are none.
    #[must_use]
    pub fn from_bytes([tag, high, low]: [u8; Self::SIZE]) -> Option<Self> {
        let length = u16::from_be_bytes([high, low]);
        let shaped = |likeness| Shape::new(length, likeness).map(Self::Vector);
        match tag {
            0 if length == 0 => Some(Self::Words),
            1 if length == 0 => Some(Self::Meaning),
            2 => shaped(Likeness::Cosine),
            3 => shaped(Likeness::Dot),
            4 => shaped(Likeness::Euclidean),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Likeness, Reading, Shape};

    fn shape(length: u16, likeness: Likeness) -> Shape {
        Shape::new(length, likeness).unwrap()
    }

    #[test]
    fn a_vector_has_a_length_that_is_not_too_great() {
        assert_eq!(Shape::new(0, Likeness::Dot), None);
        assert_eq!(Shape::new(Shape::LONGEST + 1, Likeness::Dot), None);
        let longest = shape(Shape::LONGEST, Likeness::Dot);
        assert_eq!(
            (longest.length(), longest.likeness()),
            (16_000, Likeness::Dot)
        );
    }

    #[test]
    fn a_vector_is_compared_as_it_is_or_by_where_it_points() {
        let [cosine, dot] = [Likeness::Cosine, Likeness::Dot].map(|by| shape(2, by));
        assert_eq!(cosine.fit(vec![3.0, -4.0]), Some(vec![0.6, -0.8]));
        assert_eq!(dot.fit(vec![3.0, -4.0]), Some(vec![3.0, -4.0]));
        assert_eq!(cosine.fit(vec![0.0, 0.0]), None, "it points nowhere");
        assert_eq!(dot.fit(vec![0.0, 0.0]), Some(vec![0.0, 0.0]));
        for other in [vec![1.0], vec![1.0, f32::NAN], vec![f32::INFINITY, 1.0]] {
            assert_eq!(cosine.fit(other.clone()), None, "{other:?}");
            assert_eq!(dot.fit(other.clone()), None, "{other:?}");
        }
        let apart = shape(2, Likeness::Euclidean);
        assert_eq!(apart.fit(vec![3.0, -4.0]), Some(vec![3.0, -4.0]));
        assert_eq!(apart.fit(vec![0.0, 0.0]), Some(vec![0.0, 0.0]));
        let long = cosine.fit(vec![f32::MAX, f32::MAX]).unwrap();
        assert!((long[0] - 0.5_f32.sqrt()).abs() < 1e-6, "{long:?}");
    }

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
            let told = likeness.from_there_on(score);
            assert!((told - least).abs() < 1e-9, "{likeness:?}: {told}");
        }
    }

    #[test]
    fn a_score_says_how_far_a_vector_is() {
        for (likeness, near, score, distance) in [
            (Likeness::Cosine, 0.25, 0.25, 0.75),
            (Likeness::Dot, 11.0, 11.0, -11.0),
            (Likeness::Euclidean, -9.0, 0.1, 3.0),
            (Likeness::Euclidean, 0.0, 1.0, 0.0),
        ] {
            let told = likeness.score(near);
            assert!((told - score).abs() < 1e-12, "{likeness:?}: {told}");
            assert!((likeness.distance(told) - distance).abs() < 1e-12);
        }
    }

    proptest! {
        #[test]
        fn bytes_are_one_reading_or_none(bytes: [u8; 3], tag in 0..6_u8) {
            for bytes in [bytes, [tag, 0, 0], [tag, 0, bytes[2]]] {
                if let Some(read) = Reading::from_bytes(bytes) {
                    prop_assert_eq!(read.to_bytes(), bytes);
                }
            }
        }
    }

    #[test]
    fn each_reading_is_read_as_it_was_written() {
        let vectors = [Likeness::Cosine, Likeness::Dot, Likeness::Euclidean];
        let vectors = vectors.map(|by| Reading::Vector(shape(300, by)));
        for reading in [Reading::Words, Reading::Meaning]
            .into_iter()
            .chain(vectors)
        {
            assert_eq!(Reading::from_bytes(reading.to_bytes()), Some(reading));
        }
    }
}
