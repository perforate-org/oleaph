//! By what one vector is nearer another than a third is.

use sextant_index::F32Row;

/// By what vectors are near a query, each by a number that is greater the nearer
/// it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "an index can do no more")]
pub enum Measure {
    /// Their dot product: their cosine, where both are as long as 1.
    Dot,
    /// How far apart they are: the square of that, less than zero.
    Apart,
}

#[expect(
    clippy::float_arithmetic,
    reason = "how near a vector is, is a fraction"
)]
impl Measure {
    /// About how near a vector is to a query when their dot product is about `dot`
    /// and `square` is the square of how long it is: less what all vectors have
    /// less.
    pub(in crate::index) fn about(self, dot: f32, square: f32) -> f32 {
        match self {
            Self::Dot => dot,
            Self::Apart => dot.mul_add(2.0, -square),
        }
    }

    /// How near `row`, little-endian `f32`s, is to `query`.
    pub(in crate::index) fn of(self, row: &[u8], query: &[f32]) -> f32 {
        let row = F32Row::new(row);
        match self {
            Self::Dot => row.dot(query),
            Self::Apart => -row.l2_squared(query),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Measure;

    #[test]
    fn a_vector_is_near_by_either_measure() {
        let (row, query) = ([3.0_f32, 4.0].map(f32::to_le_bytes).concat(), [1.0, 2.0]);
        for (told, near) in [
            (Measure::Dot.of(&row, &query), 11.0),
            (Measure::Apart.of(&row, &query), -8.0),
            (Measure::Dot.about(11.0, 25.0), 11.0),
            // Less the square of how long the query is.
            (Measure::Apart.about(11.0, 25.0), -3.0),
        ] {
            assert!((told - near).abs() < 1e-6, "{told}, not {near}");
        }
    }
}
