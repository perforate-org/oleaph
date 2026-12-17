//! Ranking passages by embedding, fusing rankings and reranking: the same
//! arithmetic as Gleaph's `SEARCH … RERANK` (its ADRs 0153 and 0157), so a
//! namespace ranks as a Gleaph search with the default weights does.
#![expect(
    clippy::float_arithmetic,
    reason = "the scores are the model's and BM25's, fused on a [0, 1] scale"
)]

use std::collections::BTreeMap;

use sextant_index::F32Row;

use super::dense::Dense;

/// The share of a fused score that BM25 gives; the embedding gives the
/// rest. With bekko-embedding-v1-a8m an embedding share of 0.65 to 0.8 was
/// best on MIRACL-ja, MIRACL-fr and MLDR-en (Gleaph ADR 0153).
const TEXT_SHARE: f64 = 0.3;

/// The share of a reranked score that late interaction gives; the fused
/// score gives the rest. 0.5 gained +0.074, +0.049 and +0.033 nDCG@10 over
/// the fused ranking on MIRACL-ja, MIRACL-fr and MLDR-en (Gleaph ADR 0157).
const RERANK_SHARE: f64 = 0.5;

/// What a score of 1 is worth in a [`fixed`] score.
const UNIT: f64 = 16_777_216.0;

/// A passage's key and its score in one ranking: higher is better.
pub(super) type Scored = (Vec<u8>, f64);

/// The `wanted` passages whose embeddings lie nearest `query` by dot
/// product, nearest first (ties by key), with their dot products.
pub(super) fn nearest<'a>(
    passages: impl Iterator<Item = (&'a Vec<u8>, &'a Dense)>,
    query: &[f32],
    wanted: usize,
) -> Vec<Scored> {
    let mut scored: Vec<(f32, &Vec<u8>)> = passages
        .map(|(key, dense)| (F32Row::new(dense.row()).dot(query), key))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    scored
        .into_iter()
        .take(wanted)
        .map(|(score, key)| (key.clone(), f64::from(score)))
        .collect()
}

/// The `k` best passages of a BM25 ranking and, when the index embeds, an
/// embedding ranking, by [`normalized`] with [`TEXT_SHARE`].
pub(super) fn hybrid(lexical: &[Scored], nearest: Option<&[Scored]>, k: usize) -> Vec<Scored> {
    nearest.map_or_else(
        || normalized([(lexical, 1.0)], k),
        |nearest| normalized([(lexical, TEXT_SHARE), (nearest, 1.0 - TEXT_SHARE)], k),
    )
}

/// The `k` best passages of `lists`, each a ranking and its share, by the
/// shares' sum of each ranking's min-max normalized scores (a convex
/// combination; Bruch, Gai and Ingber, TOIS 2023): best first, ties by
/// key. A passage a ranking lacks earns nothing from it; a ranking whose
/// scores are all equal scores each of its passages 1.
fn normalized<const N: usize>(lists: [(&[Scored], f64); N], k: usize) -> Vec<Scored> {
    let mut fused: BTreeMap<&Vec<u8>, f64> = BTreeMap::new();
    for (list, share) in lists {
        let scale = MinMax::over(list.iter().map(|(_, score)| *score));
        for (key, score) in list {
            let fused = fused.entry(key).or_default();
            *fused = share.mul_add(scale.scale(*score), *fused);
        }
    }
    let mut ranked: Vec<Scored> = fused
        .into_iter()
        .map(|(key, score)| (key.clone(), score))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(k);
    ranked
}

/// `window` (best first) reranked by
/// `(1 − RERANK_SHARE)·minmax(score) + RERANK_SHARE·minmax(late)`, where
/// `late` holds each passage's late-interaction score in window order and
/// a passage without one takes the window's lowest. Ties keep the window's
/// order.
pub(super) fn rerank(window: Vec<Scored>, late: &[Option<f32>]) -> Vec<Scored> {
    let scale = MinMax::over(window.iter().map(|(_, score)| *score));
    let floor = late
        .iter()
        .flatten()
        .copied()
        .reduce(f32::min)
        .map(f64::from);
    let late_scale = MinMax::over(late.iter().flatten().map(|&score| f64::from(score)));
    let mut mixed: Vec<Scored> = window
        .into_iter()
        .zip(late.iter().copied().chain(std::iter::repeat(None)))
        .map(|((key, score), late)| {
            let late = late
                .map(f64::from)
                .or(floor)
                .map_or(0.0, |late| late_scale.scale(late));
            let mixed = RERANK_SHARE.mul_add(late, (1.0 - RERANK_SHARE) * scale.scale(score));
            (key, mixed)
        })
        .collect();
    mixed.sort_by(|a, b| b.1.total_cmp(&a.1));
    mixed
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

/// Scales values into `[0, 1]` over the lowest and highest of a list;
/// every value is 1 when they are all equal.
#[derive(Debug, Clone, Copy)]
struct MinMax {
    low: f64,
    span: f64,
}

impl MinMax {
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
    use super::{Scored, fixed, hybrid, normalized, rerank};

    fn scored(list: &[(&str, f64)]) -> Vec<Scored> {
        list.iter()
            .map(|(key, score)| (key.as_bytes().to_vec(), *score))
            .collect()
    }

    fn order(ranked: &[Scored]) -> Vec<&str> {
        ranked
            .iter()
            .map(|(key, _)| std::str::from_utf8(key).unwrap())
            .collect()
    }

    #[test]
    fn a_passage_both_rankings_hold_rises() {
        let words = scored(&[("a", 9.0), ("b", 5.0), ("c", 1.0)]);
        let meaning = scored(&[("d", 0.9), ("b", 0.8), ("a", 0.1)]);
        let fused = normalized([(&words, 0.3), (&meaning, 0.7)], 3);
        assert_eq!(order(&fused), ["b", "d", "a"], "{fused:?}");
        let first = fused.first().map_or(0.0, |(_, score)| *score);
        // 0.3·(5 − 1)/8 + 0.7·(0.8 − 0.1)/0.8
        assert!((first - 0.7625).abs() < 1e-12, "b gains from both: {first}");
    }

    #[test]
    fn the_embedding_gives_most_of_a_hybrid_score() {
        let words = scored(&[("a", 2.0), ("b", 1.0)]);
        let meaning = scored(&[("b", 0.9), ("a", 0.1)]);
        let scores: Vec<u32> = hybrid(&words, Some(&meaning), 2)
            .iter()
            .map(|(_, score)| fixed(*score))
            .collect();
        // b: 0.7 from the embedding alone; a: 0.3 from words alone.
        assert_eq!(scores, [11_744_051, 5_033_164]);
        let alone: Vec<u32> = hybrid(&words, None, 2)
            .iter()
            .map(|(_, score)| fixed(*score))
            .collect();
        assert_eq!(alone, [1 << 24, 0], "words alone weigh fully");
    }

    #[test]
    fn equal_scores_all_count_as_the_best_and_k_cuts() {
        let words = scored(&[("b", 2.0), ("a", 2.0)]);
        let fused = normalized([(&words, 0.3)], 1);
        assert_eq!(order(&fused), ["a"], "ties go by key");
        assert_eq!(
            fixed(fused.first().map_or(0.0, |(_, score)| *score)),
            5_033_164
        );
    }

    #[test]
    fn late_interaction_reorders_the_window() {
        let window = scored(&[("a", 1.0), ("b", 0.9), ("c", 0.0)]);
        let reranked = rerank(window, &[Some(0.1), Some(0.9), None]);
        assert_eq!(order(&reranked), ["b", "a", "c"], "{reranked:?}");
        let scores: Vec<u32> = reranked.iter().map(|(_, score)| fixed(*score)).collect();
        // b: 0.5·0.9 + 0.5·1; a: 0.5·1 + 0.5·0; c takes the lowest late score.
        assert_eq!(scores, [15_938_355, 8_388_608, 0]);
    }

    #[test]
    fn without_late_scores_the_window_keeps_its_order() {
        let window = scored(&[("a", 3.0), ("b", 2.0)]);
        let reranked = rerank(window, &[]);
        assert_eq!(order(&reranked), ["a", "b"]);
    }

    #[test]
    fn fixed_point_clamps_to_its_scale() {
        assert_eq!(fixed(1.0), 1 << 24);
        assert_eq!(fixed(2.0), 1 << 24);
        assert_eq!(fixed(-1.0), 0);
        assert_eq!(fixed(f64::NAN), 0);
    }
}
