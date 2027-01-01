//! Puts a ranking by words and one by meaning together, and ranks the best of
//! both again: by scores that are each brought onto a `[0, 1]` scale, a convex
//! combination (Bruch, Gai and Ingber, TOIS 2023), or by places alone. And
//! [spreads](Spread) a ranking over a graph, for what is linked to much of it.
#![expect(
    clippy::float_arithmetic,
    reason = "the scores are a model's and BM25's, fused on a [0, 1] scale"
)]

mod spread;

use std::collections::BTreeMap;

pub use spread::{Pulls, ROUNDS, Spread};

/// What was found and its score in one ranking: higher is better.
pub type Scored<P> = (P, f64);

/// What a place is added to where places are fused (Cormack, Clarke and Buettcher,
/// SIGIR 2009): the greater, the less the first few count for.
const PLACES: f64 = 60.0;

/// How much each of two rankings counts for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weights {
    words: f64,
    meaning: f64,
}

impl Weights {
    /// The shares of scores. With bekko-embedding-v1-a8m, over 50,000 documents
    /// each of MIRACL's English and Japanese articles and ESCI's American and
    /// Japanese products, 0.3 was best for the words of the articles and 0.5 for
    /// the products, mistyped queries above all; 0.4 is within 0.005 nDCG@10 of
    /// the best for each asked in full.
    pub const OF_SCORES: Self = Self {
        words: 0.4,
        meaning: 0.6,
    };

    /// Both the same, as places are fused.
    pub const OF_PLACES: Self = Self {
        words: 1.0,
        meaning: 1.0,
    };

    /// `words` and `meaning`, neither of which is less than nothing, nor both
    /// nothing.
    #[must_use]
    pub fn new(words: f64, meaning: f64) -> Option<Self> {
        let both = words + meaning;
        let is_any = words >= 0.0 && meaning >= 0.0 && both > 0.0 && both.is_finite();
        is_any.then_some(Self { words, meaning })
    }

    /// That of the words.
    #[must_use]
    pub const fn words(self) -> f64 {
        self.words
    }

    /// That of the meaning.
    #[must_use]
    pub const fn meaning(self) -> f64 {
        self.meaning
    }

    /// What something comes to that words score so, and its meaning. Where nothing
    /// tells its meaning yet, which says nothing against it, its words count for
    /// both.
    fn mixed(self, words: f64, meaning: Option<f64>) -> f64 {
        meaning.map_or((self.words + self.meaning) * words, |meaning| {
            self.words.mul_add(words, self.meaning * meaning)
        })
    }
}

/// How two rankings are fused.
#[derive(Debug, Clone, Copy, PartialEq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "by what they say, or by order alone"
)]
pub enum Fusion {
    /// By the sum of their scores, each scaled into `[0, 1]`.
    Scores(Weights),
    /// By the places that each has in them.
    Places(Weights),
}

impl Default for Fusion {
    fn default() -> Self {
        Self::Scores(Weights::OF_SCORES)
    }
}

/// How much of a score a second look at the best gives; what they were found with
/// gives the rest.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Share(
    /// From 0 to 1.
    f64,
);

impl Share {
    /// Of late interaction: 0.5 gained +0.074, +0.049 and +0.033 nDCG@10 over the
    /// fused ranking on MIRACL-ja, MIRACL-fr and MLDR-en (Gleaph ADR 0157).
    pub const OF_LATE: Self = Self(0.5);

    /// `share`, if it is from 0 to 1.
    #[must_use]
    pub fn new(share: f64) -> Option<Self> {
        (0.0..=1.0).contains(&share).then_some(Self(share))
    }
}

/// The `most` best by `words` and by `near`, as `fusion` puts them together, the
/// best first and ties in the order of `P`.
///
/// `words` has the score of BM25 of whatever has some of the words, and `near` how
/// near each is: of the best of both, whichever they are the best by. What is not
/// in `words` has none of them, and what is not in `near` nothing tells that of.
#[must_use]
pub fn fused<P: Ord + Clone>(
    words: &[Scored<P>],
    near: &[Scored<P>],
    fusion: Fusion,
    most: usize,
) -> Vec<Scored<P>> {
    let (weights, words, near) = match fusion {
        Fusion::Scores(weights) => {
            let (by_words, by_meaning) = (Scale::of_words(words), Scale::over(scores(near)));
            let scaled = |ranking: &[Scored<P>], scale: Scale| {
                let each = ranking.iter();
                let each = each.map(|(found, score)| (found.clone(), scale.scale(*score)));
                each.collect::<Vec<_>>()
            };
            (weights, scaled(words, by_words), scaled(near, by_meaning))
        }
        Fusion::Places(weights) => (weights, by_places(words), by_places(near)),
    };
    let near: BTreeMap<_, _> = near.into_iter().collect();
    let mut all: BTreeMap<P, f64> = near
        .iter()
        .map(|(found, near)| (found.clone(), weights.mixed(0.0, Some(*near))))
        .collect();
    for (found, score) in words {
        let mixed = weights.mixed(score, near.get(&found).copied());
        let _alone = all.insert(found, mixed);
    }
    best_first(all.into_iter().collect(), most)
}

/// The `most` best of `ranking`, the best first: ties keep their order.
fn best_first<P>(mut ranking: Vec<Scored<P>>, most: usize) -> Vec<Scored<P>> {
    ranking.sort_by(|(_, one), (_, other)| other.total_cmp(one));
    ranking.truncate(most);
    ranking
}

/// A ranking by words alone, each from 0, which whatever has none of them scores,
/// to 1, which the best does.
#[must_use]
pub fn alone<P: Clone>(words: &[Scored<P>]) -> Vec<Scored<P>> {
    let scale = Scale::of_words(words);
    let each = words.iter();
    each.map(|(found, score)| (found.clone(), scale.scale(*score)))
        .collect()
}

/// `window` (best first) ranked again by another score of each.
///
/// It is `(1 − share)·minmax(score) + share·minmax(again)`, where `again` holds the other
/// score of each, in the order of `window`. One without it, as nothing tells it
/// yet, is scored by `minmax(score)` alone. Ties keep their order.
#[must_use]
pub fn reranked<P>(window: Vec<Scored<P>>, again: &[Option<f64>], share: Share) -> Vec<Scored<P>> {
    let Share(share) = share;
    let (first, second) = (
        Scale::over(scores(&window)),
        Scale::over(again.iter().flatten().copied()),
    );
    let others = again.iter().copied().chain(std::iter::repeat(None));
    let mut mixed: Vec<Scored<P>> = window
        .into_iter()
        .zip(others)
        .map(|((found, score), other)| {
            let score = first.scale(score);
            let mixed = other.map_or(score, |other| {
                share.mul_add(second.scale(other), (1.0 - share) * score)
            });
            (found, mixed)
        })
        .collect();
    mixed.sort_by(|(_, one), (_, other)| other.total_cmp(one));
    mixed
}

fn scores<P>(ranking: &[Scored<P>]) -> impl Iterator<Item = f64> {
    ranking.iter().map(|(_, score)| *score)
}

/// Each of `ranking` with what its place is worth: equal scores have one place.
fn by_places<P: Ord + Clone>(ranking: &[Scored<P>]) -> Vec<Scored<P>> {
    let mut ranked = ranking.to_vec();
    ranked.sort_by(|(_, one), (_, other)| other.total_cmp(one));
    let (mut place, mut passed, mut last) = (0.0, 0.0, None);
    for (_, score) in &mut ranked {
        passed += 1.0;
        if last != Some(*score) {
            (place, last) = (passed, Some(*score));
        }
        *score = 1.0 / (PLACES + place);
    }
    ranked
}

/// Scales values into `[0, 1]`, from a lowest to a highest; every value is 1 when
/// they are equal.
#[derive(Debug, Clone, Copy)]
struct Scale {
    low: f64,
    span: f64,
}

impl Scale {
    /// From 0, which whatever has none of the words scores, to the highest of a
    /// BM25 ranking: the last of it still has some.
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
    use super::{Fusion, Scored, Share, Weights, alone, fused, reranked};

    /// How far a sum may be from what it is to be.
    const NEARLY: f64 = 1e-9;

    fn is(ranked: &[Scored<&str>], wanted: &[Scored<&str>]) {
        let is_same = ranked.len() == wanted.len()
            && ranked
                .iter()
                .zip(wanted)
                .all(|((found, score), (one, of))| found == one && (score - of).abs() < NEARLY);
        assert!(is_same, "{ranked:?}, not {wanted:?}");
    }

    #[test]
    fn what_both_rankings_like_rises() {
        let words = [("a", 8.0), ("b", 4.0)];
        let near = [("c", 1.0), ("b", 0.75), ("a", 0.0)];
        let wanted = [("b", 0.65), ("c", 0.6), ("a", 0.4)];
        is(&fused(&words, &near, Fusion::default(), 10), &wanted);
        is(&fused(&words, &near, Fusion::default(), 1), &wanted[..1]);
        let words_only = Fusion::Scores(Weights::new(2.0, 0.0).unwrap());
        is(
            &fused(&words, &near, words_only, 10),
            &[("a", 2.0), ("b", 1.0), ("c", 0.0)],
        );
    }

    #[test]
    fn words_alone_score_what_has_no_vector_yet() {
        let words = [("new", 8.0), ("a", 8.0), ("newer", 2.0)];
        let near = [("b", 0.75), ("a", 0.25)];
        let wanted = [("new", 1.0), ("b", 0.6), ("a", 0.4), ("newer", 0.25)];
        is(&fused(&words, &near, Fusion::default(), 10), &wanted);
    }

    #[test]
    fn places_count_and_not_how_far_they_are_apart() {
        let words = [("a", 800.0), ("b", 4.0), ("d", 4.0)];
        let near = [("a", 0.1), ("b", 0.9), ("d", 0.05)];
        let places = Fusion::Places(Weights::OF_PLACES);
        let wanted = [
            ("a", 1.0 / 61.0 + 1.0 / 62.0),
            ("b", 1.0 / 62.0 + 1.0 / 61.0),
            ("d", 1.0 / 62.0 + 1.0 / 63.0),
        ];
        is(&fused(&words, &near, places, 10), &wanted);
        let mostly_near = Fusion::Places(Weights::new(1.0, 3.0).unwrap());
        let ranked = fused(&words, &near, mostly_near, 1);
        is(&ranked, &[("b", 1.0 / 62.0 + 3.0 / 61.0)]);
    }

    #[test]
    fn words_alone_are_scored_beside_the_best() {
        is(
            &alone(&[("a", 8.0), ("b", 2.0)]),
            &[("a", 1.0), ("b", 0.25)],
        );
        is(&alone(&[("a", 0.0)]), &[("a", 1.0)]);
    }

    #[test]
    fn a_second_look_reorders_the_best() {
        let window = vec![("a", 1.0), ("b", 0.9), ("new", 0.6), ("c", 0.0)];
        let again = [Some(0.1), Some(0.9), None, Some(0.1)];
        let wanted = [("b", 0.95), ("new", 0.6), ("a", 0.5), ("c", 0.0)];
        is(&reranked(window.clone(), &again, Share::OF_LATE), &wanted);
        let all = Share::new(1.0).unwrap();
        is(
            &reranked(window, &again, all),
            &[("b", 1.0), ("new", 0.6), ("a", 0.0), ("c", 0.0)],
        );
        is(
            &reranked(vec![("a", 3.0), ("b", 2.0)], &[], Share::OF_LATE),
            &[("a", 1.0), ("b", 0.0)],
        );
    }

    #[test]
    fn a_weight_is_something_and_a_share_a_part() {
        for (words, meaning, is_any) in [
            (0.0, 1.0, true),
            (1.0, 0.0, true),
            (0.0, 0.0, false),
            (-0.1, 1.0, false),
            (1.0, -0.1, false),
            (f64::NAN, 1.0, false),
            (f64::INFINITY, 1.0, false),
        ] {
            let weights = Weights::new(words, meaning);
            assert_eq!(weights.is_some(), is_any, "{words} {meaning}");
            let both = weights.map(|both| (both.words(), both.meaning()));
            assert_eq!(both, is_any.then_some((words, meaning)));
        }
        for (share, is_part) in [(0.0, true), (1.0, true), (1.1, false), (-0.1, false)] {
            assert_eq!(Share::new(share).is_some(), is_part, "{share}");
        }
        assert_eq!(Share::new(f64::NAN), None);
    }
}
