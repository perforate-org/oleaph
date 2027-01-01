//! Ranking by a reader the best that were found by words and by meaning, and the
//! scores that hits have.
#![expect(
    clippy::float_arithmetic,
    reason = "the scores are the model's and BM25's, mixed on a [0, 1] scale"
)]

use concorde_rank::SCORE_SCALE;
pub(super) use oleaph_fuse::Scored;

/// The share of a read passage's score that reading it gives; the score it
/// was found with gives the rest. With hs-rerank-1, 0.65 and 0.8 ranked
/// better than 0.5 and than reading alone, over questions to encyclopedias
/// and to shops.
const READ_SHARE: f64 = 0.8;

/// What a reranker's log-odds are divided by: it is so sure of most that
/// their likelihoods hardly differ.
const DOUBT: f64 = 3.0;

/// What a score of 1 is worth in a [`fixed`] score.
const UNIT: f64 = 16_777_216.0;

/// The score by words that BM25 has for a document that has some of them, which
/// it tells of as a whole number: greater than zero, though a word that all of
/// very many documents have counts so little that it is nothing.
pub(super) fn unscaled(score: f64) -> f64 {
    score.max(1.0) / f64::from(SCORE_SCALE)
}

/// `read` (best first) as reading ranks them, by
/// `(1 − READ_SHARE)·score + READ_SHARE·likelihood`, then `unread` in their
/// order. `log_odds` holds how well each of `read` answers, in order; one
/// without is scored by its score alone. Those read score in the upper half
/// of `[0, 1]` and the others in the lower, so that several rankings merge
/// by score. Ties keep their order.
pub(super) fn read<P>(
    read: Vec<Scored<P>>,
    log_odds: &[Option<f32>],
    unread: Vec<Scored<P>>,
) -> Vec<Scored<P>> {
    let mut ranked: Vec<Scored<P>> = read
        .into_iter()
        .zip(log_odds.iter().copied().chain(std::iter::repeat(None)))
        .map(|((key, score), log_odds)| {
            let mixed = log_odds.map_or(score, |log_odds| {
                let likelihood = 1.0 / (1.0 + (-f64::from(log_odds) / DOUBT).exp());
                READ_SHARE.mul_add(likelihood, (1.0 - READ_SHARE) * score)
            });
            (key, f64::midpoint(1.0, mixed))
        })
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    ranked.extend(
        unread
            .into_iter()
            .map(|(key, score)| (key, f64::midpoint(0.0, score))),
    );
    ranked
}

/// `score`, on a `[0, 1]` scale, as a fixed-point number whose 1 is 2^24.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the score is clamped into [0, 1] first, so the product fits a u32 and is not negative"
)]
pub(super) fn fixed(score: f64) -> u32 {
    (score.clamp(0.0, 1.0) * UNIT) as u32
}

#[cfg(test)]
mod tests {
    use super::{Scored, fixed, read};

    fn scored(list: &[(&str, f64)]) -> Vec<Scored<Vec<u8>>> {
        list.iter()
            .map(|(key, score)| (key.as_bytes().to_vec(), *score))
            .collect()
    }

    fn order(ranked: &[Scored<Vec<u8>>]) -> Vec<&str> {
        ranked
            .iter()
            .map(|(key, _)| std::str::from_utf8(key).unwrap())
            .collect()
    }

    #[test]
    fn reading_ranks_what_was_read_before_the_rest() {
        let found = scored(&[("a", 1.0), ("b", 0.5), ("c", 0.0)]);
        let rest = scored(&[("d", 0.9), ("e", 0.5)]);
        // Likelihoods of 1/4, 1 and, for the one that was not read, none.
        let third = -3.0 * 3_f32.ln();
        let ranked = read(found, &[Some(third), Some(90.0), None], rest);
        // b: (1 + 0.8·1 + 0.2·0.5)/2; a: (1 + 0.8/4 + 0.2)/2; c: (1 + 0)/2;
        // the others half their scores.
        let expected = [
            ("b", 0.95),
            ("a", 0.7),
            ("c", 0.5),
            ("d", 0.45),
            ("e", 0.25),
        ];
        assert_eq!(order(&ranked), expected.map(|(key, _)| key));
        for ((key, score), (_, wanted)) in ranked.iter().zip(expected) {
            assert!((score - wanted).abs() < 1e-6, "{key:?}: {score}");
        }
    }

    #[test]
    fn fixed_point_clamps_to_its_scale() {
        assert_eq!(fixed(1.0), 1 << 24);
        assert_eq!(fixed(2.0), 1 << 24);
        assert_eq!(fixed(-1.0), 0);
        assert_eq!(fixed(f64::NAN), 0);
    }
}
