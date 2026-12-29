//! Fusing a ranking by words and one by meaning, and reranking the best: a
//! convex combination of scores, as Gleaph's `SEARCH … RERANK` (its ADRs 0153
//! and 0157), but with every passage scored by both.
#![expect(
    clippy::float_arithmetic,
    reason = "the scores are the model's and BM25's, fused on a [0, 1] scale"
)]

use std::collections::BTreeMap;

use concorde_rank::SCORE_SCALE;

/// The share of a fused score that BM25 gives; the embedding gives the
/// rest. With bekko-embedding-v1-a8m, over 50,000 documents each of MIRACL's
/// English and Japanese articles and ESCI's American and Japanese products,
/// 0.3 was best for the articles and 0.5 for the products, mistyped queries
/// above all; 0.4 is within 0.005 nDCG@10 of the best for each asked in full.
const TEXT_SHARE: f64 = 0.4;

/// The share of a reranked score that late interaction gives; the fused
/// score gives the rest. 0.5 gained +0.074, +0.049 and +0.033 nDCG@10 over
/// the fused ranking on MIRACL-ja, MIRACL-fr and MLDR-en (Gleaph ADR 0157).
const RERANK_SHARE: f64 = 0.5;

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

/// A passage and its score in one ranking: higher is better. Ties go by the
/// passages' order.
pub(super) type Scored<P> = (P, f64);

/// A BM25 ranking, which is all there is when the index does not embed, on
/// its [`Scale::of_words`].
pub(super) fn alone<P: Clone>(lexical: &[Scored<P>]) -> Vec<Scored<P>> {
    let scale = Scale::of_words(lexical);
    lexical
        .iter()
        .map(|(passage, score)| (passage.clone(), scale.scale(*score)))
        .collect()
}

/// The `k` best passages by BM25 and by the embedding, by the sum of both
/// scores, each scaled into `[0, 1]`, with [`TEXT_SHARE`] (a convex
/// combination; Bruch, Gai and Ingber, TOIS 2023).
///
/// `near` holds the embedding's score of the passages nearest the query and
/// of those of `lexical`. BM25 alone scores one of `lexical` that is not
/// among them: it is not embedded yet, which says nothing against it.
pub(super) fn hybrid<P: Ord + Clone>(
    lexical: &[Scored<P>],
    near: &[Scored<P>],
    k: usize,
) -> Vec<Scored<P>> {
    let (words, meaning) = (Scale::of_words(lexical), Scale::over(scores(near)));
    let mut fused: BTreeMap<&P, f64> = near
        .iter()
        .map(|(passage, score)| (passage, (1.0 - TEXT_SHARE) * meaning.scale(*score)))
        .collect();
    for (passage, score) in lexical {
        let score = words.scale(*score);
        let _fused = fused
            .entry(passage)
            .and_modify(|fused| *fused = TEXT_SHARE.mul_add(score, *fused))
            .or_insert(score);
    }
    let mut ranked: Vec<Scored<P>> = fused
        .into_iter()
        .map(|(passage, score)| (passage.clone(), score))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(k);
    ranked
}

fn scores<P>(ranking: &[Scored<P>]) -> impl Iterator<Item = f64> {
    ranking.iter().map(|(_, score)| *score)
}

/// `window` (best first) reranked by
/// `(1 − RERANK_SHARE)·minmax(score) + RERANK_SHARE·minmax(late)`, where
/// `late` holds each passage's late-interaction score in window order. One
/// without it, as it is not embedded yet, is scored by `minmax(score)`
/// alone. Ties keep the window's order.
pub(super) fn rerank<P>(window: Vec<Scored<P>>, late: &[Option<f32>]) -> Vec<Scored<P>> {
    let scale = Scale::over(scores(&window));
    let late_scale = Scale::over(late.iter().flatten().map(|&score| f64::from(score)));
    let mut mixed: Vec<Scored<P>> = window
        .into_iter()
        .zip(late.iter().copied().chain(std::iter::repeat(None)))
        .map(|((key, score), late)| {
            let fused = scale.scale(score);
            let mixed = late.map_or(fused, |late| {
                let late = late_scale.scale(f64::from(late));
                RERANK_SHARE.mul_add(late, (1.0 - RERANK_SHARE) * fused)
            });
            (key, mixed)
        })
        .collect();
    mixed.sort_by(|a, b| b.1.total_cmp(&a.1));
    mixed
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

/// Scales values into `[0, 1]`, from a lowest to a highest; every value is 1
/// when they are equal.
#[derive(Debug, Clone, Copy)]
struct Scale {
    low: f64,
    span: f64,
}

impl Scale {
    /// From 0, which a document with none of the words scores, to the
    /// highest of a BM25 ranking: the last of it still has some.
    fn of_words<P>(ranking: &[Scored<P>]) -> Self {
        Self::over(std::iter::once(0.0).chain(scores(ranking)))
    }

    /// From the lowest of `values` to the highest.
    fn over(values: impl Iterator<Item = f64>) -> Self {
        let (low, high) = values.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), value| {
            (low.min(value), high.max(value))
        });
        Self {
            low,
            span: high - low,
        }
    }

    fn scale(self, value: f64) -> f64 {
        if self.span > 0.0 {
            (value - self.low) / self.span
        } else {
            1.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Scored, alone, fixed, hybrid, read, rerank};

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

    fn points(ranked: &[Scored<Vec<u8>>]) -> Vec<(&str, u32)> {
        let points = ranked.iter().map(|(_, score)| fixed(*score));
        order(ranked).into_iter().zip(points).collect()
    }

    /// What the best of the words alone, or of the embedding alone, scores.
    const WORDS: u32 = 6_710_886;
    const MEANING: u32 = 10_066_329;

    #[test]
    fn a_passage_both_rankings_like_rises() {
        let words = scored(&[("a", 8.0), ("b", 4.0)]);
        let near = scored(&[("c", 1.0), ("b", 0.75), ("a", 0.0)]);
        let fused = hybrid(&words, &near, 10);
        // b: 0.4·4/8 + 0.6·0.75
        let expected = [("b", 10_905_190), ("c", MEANING), ("a", WORDS)];
        assert_eq!(points(&fused), expected);
        assert_eq!(order(&hybrid(&words, &near, 1)), ["b"], "k cuts");
    }

    #[test]
    fn words_alone_score_a_passage_not_embedded_yet() {
        let words = scored(&[("new", 8.0), ("a", 8.0), ("newer", 2.0)]);
        let near = scored(&[("b", 0.75), ("a", 0.25)]);
        let expected = [
            ("new", 1 << 24),
            ("b", MEANING),
            ("a", WORDS),
            ("newer", 1 << 22),
        ];
        assert_eq!(points(&hybrid(&words, &near, 10)), expected);
    }

    #[test]
    fn words_alone_are_scored_beside_the_best() {
        let words = scored(&[("a", 8.0), ("b", 2.0)]);
        assert_eq!(points(&alone(&words)), [("a", 1 << 24), ("b", 1 << 22)]);
        let same = scored(&[("a", 0.0)]);
        assert_eq!(points(&alone(&same)), [("a", 1 << 24)], "all are the best");
    }

    #[test]
    fn late_interaction_reorders_the_window() {
        let window = scored(&[("a", 1.0), ("b", 0.9), ("new", 0.6), ("c", 0.0)]);
        let reranked = rerank(window, &[Some(0.1), Some(0.9), None, Some(0.1)]);
        assert_eq!(order(&reranked), ["b", "new", "a", "c"], "{reranked:?}");
        let scores: Vec<u32> = reranked.iter().map(|(_, score)| fixed(*score)).collect();
        // b: 0.5·0.9 + 0.5·1; new: its 0.6 alone; a: 0.5·1 + 0.5·0.
        assert_eq!(scores, [15_938_355, 10_066_329, 8_388_608, 0]);
    }

    #[test]
    fn without_late_scores_the_window_keeps_its_order() {
        let window = scored(&[("a", 3.0), ("b", 2.0)]);
        let reranked = rerank(window, &[]);
        assert_eq!(order(&reranked), ["a", "b"]);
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
