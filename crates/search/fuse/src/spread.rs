//! Spreads what a search found over a graph, for what is linked to much of it.
//!
//! What was found shares one unit of weight, each as much as it scored, and passes it on
//! over its links: that is a personalized page rank, whose restart is at what was found. It
//! is come near to by forward push (Andersen, Chung and Lang, FOCS 2006): only what holds
//! more than a little for each of its links passes it on, so that no more links are read
//! than that leaves, however large the graph is. All that may pass something on does so at
//! once, so that each of a few rounds reads the links of many together.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Scale, Scored, best_first, scores};

/// How much of what something holds stays with it when it passes the rest on.
const STAYS: f64 = 0.15;

/// How much something holds for each of its links at least to pass it on. Gleaph measured
/// this over 129 thousand nodes of `STaRK` Prime and 1.9 million of MAG: it ranks as well
/// as the whole graph does, and reads some 25 thousand links in either.
const LITTLE: f64 = 1e-5;

/// How many of the best pass something on to begin with.
const SEEDS: usize = 20;

/// The most links of one of those: it passes on nothing if it has more, as what is linked
/// to so much says little of any.
const SEED_LINKS: u32 = 10_000;

/// How often what something holds is passed on: as often as it takes for the ranking to be
/// that of the whole graph, by the same measure.
pub const ROUNDS: usize = 5;

/// What the worst of what was found counts for: it was found still.
const WORST: f64 = 0.05;

/// How much what is not of the search itself counts for beside how well something was found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pulls {
    rank: f64,
    beside: f64,
}

impl Default for Pulls {
    /// Between what was best for either graph of `STaRK`: 0.2 and 0.3 in Prime, 5 and 0.5 in
    /// MAG.
    fn default() -> Self {
        Self {
            rank: 1.0,
            beside: 0.3,
        }
    }
}

impl Pulls {
    /// `rank` for the page rank of something, and `beside` for a link to one of the best:
    /// neither is less than nothing.
    #[must_use]
    pub fn new(rank: f64, beside: f64) -> Option<Self> {
        let is_one = |pull: f64| pull.is_finite() && pull >= 0.0;
        (is_one(rank) && is_one(beside)).then_some(Self { rank, beside })
    }

    /// That of the page rank.
    #[must_use]
    pub const fn rank(self) -> f64 {
        self.rank
    }

    /// That of a link to one of the best.
    #[must_use]
    pub const fn beside(self) -> f64 {
        self.beside
    }
}

/// What is known of the links of something.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Links<P> {
    /// That there are at least so many.
    AtLeast(u32),
    /// Where each of them leads, in order.
    To(Vec<P>),
}

/// Something that the spread came to.
#[derive(Debug, Clone)]
struct Spot<P> {
    /// How well it was found, from [`WORST`] to 1, or 0.
    found: f64,
    /// How many links it is from the best, as far as that is known.
    away: u8,
    links: Links<P>,
    /// What it holds and may pass on.
    held: f64,
    /// What stayed with it.
    kept: f64,
}

impl<P> Spot<P> {
    const fn new(away: u8) -> Self {
        Self {
            found: 0.0,
            away,
            links: Links::AtLeast(0),
            held: 0.0,
            kept: 0.0,
        }
    }

    /// The most links that it passes on what it holds over.
    fn most(&self) -> u32 {
        if self.away == 0 && self.held > LITTLE {
            return SEED_LINKS;
        }
        let most = (self.held / LITTLE).floor().min(f64::from(SEED_LINKS));
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "it is from 0 to 10 000"
        )]
        {
            most as u32
        }
    }

    /// Where it passes on what it holds.
    fn onward(&self) -> Option<&[P]> {
        let Links::To(links) = &self.links else {
            return None;
        };
        let most = usize::try_from(self.most()).unwrap_or(usize::MAX);
        (!links.is_empty() && links.len() <= most).then_some(links)
    }

    /// Its page rank: what stayed with it, and would of what it holds.
    fn rank(&self) -> f64 {
        STAYS.mul_add(self.held, self.kept)
    }
}

/// How far what a search found is spread over a graph.
#[derive(Debug, Clone)]
pub struct Spread<P> {
    spots: BTreeMap<P, Spot<P>>,
    /// From how many links away nothing passes anything on.
    reach: u8,
}

impl<P: Ord + Clone> Spread<P> {
    /// That of what was `found`, the best first, no more than `reach` links from the best of
    /// it, if that is to be.
    #[must_use]
    pub fn of(found: &[Scored<P>], reach: Option<u8>) -> Self {
        let scale = Scale::over(scores(found));
        let scaled = |score| (1.0 - WORST).mul_add(scale.scale(score), WORST);
        let seeds = found.iter().take(SEEDS);
        let all: f64 = seeds.map(|(_, score)| scaled(*score)).sum();
        let spots = found.iter().enumerate().map(|(at, (one, score))| {
            let well = scaled(*score);
            let (away, held) = if at < SEEDS {
                (0, well / all)
            } else {
                (u8::MAX, 0.0)
            };
            let spot = Spot {
                found: well,
                held,
                ..Spot::new(away)
            };
            (one.clone(), spot)
        });
        Self {
            spots: spots.collect(),
            reach: reach.unwrap_or(u8::MAX),
        }
    }

    /// What may pass something on, but for its links, which are still to be [told](Self::tell)
    /// of: all of them, or as many as the number beside it.
    pub fn asks(&self) -> impl Iterator<Item = (&P, u32)> {
        self.spots.iter().filter_map(|(one, spot)| {
            let Links::AtLeast(least) = spot.links else {
                return None;
            };
            let most = spot.most();
            // One more tells that there are too many.
            (most > 0 && most >= least && spot.away < self.reach)
                .then(|| (one, most.saturating_add(1)))
        })
    }

    /// Takes the `links` of `one`, where each leads, of which as many as `asked` were to be
    /// told of.
    pub fn tell(&mut self, one: &P, asked: u32, mut links: Vec<P>) {
        if let Some(spot) = self.spots.get_mut(one) {
            spot.links = if u32::try_from(links.len()).is_ok_and(|told| told < asked) {
                links.sort_unstable();
                Links::To(links)
            } else {
                Links::AtLeast(asked)
            };
        }
    }

    /// Passes on what each holds of which the links are known: the next round.
    pub fn pass(&mut self) {
        let mut passed: BTreeMap<P, (f64, u8)> = BTreeMap::new();
        for spot in self.spots.values_mut() {
            if spot.away >= self.reach {
                continue;
            }
            let Some(links) = spot.onward() else {
                continue;
            };
            let count = u32::try_from(links.len()).map_or(f64::INFINITY, f64::from);
            let each = (1.0 - STAYS) * spot.held / count;
            let away = spot.away.saturating_add(1);
            for to in links {
                let (held, least) = passed.entry(to.clone()).or_insert((0.0, away));
                *held += each;
                *least = away.min(*least);
            }
            spot.kept = spot.rank();
            spot.held = 0.0;
        }
        for (to, (held, away)) in passed {
            let spot = self.spots.entry(to).or_insert_with(|| Spot::new(away));
            spot.held += held;
            spot.away = away.min(spot.away);
        }
    }

    /// All that it came to, in order.
    pub fn reached(&self) -> impl Iterator<Item = &P> {
        self.spots.keys()
    }

    /// The `most` best of those that it came to and that `counts` says count, the best first
    /// and ties in the order of `P`: by how well each was found, and its page rank beside that
    /// of the others and a link to one of the best for what they [pull](Pulls).
    #[must_use]
    pub fn ranked(&self, counts: impl Fn(&P) -> bool, pulls: Pulls, most: usize) -> Vec<Scored<P>> {
        let best = self.spots.values().filter(|spot| spot.away == 0);
        let linked = best.filter_map(|spot| match &spot.links {
            Links::To(links) => Some(links),
            Links::AtLeast(_) => None,
        });
        let linked: BTreeSet<_> = linked.flatten().collect();
        let counted = self.spots.iter().filter(|(one, _)| counts(one));
        let counted: Vec<_> = counted.collect();
        let scale = Scale::over(counted.iter().map(|(_, spot)| spot.rank()));
        let ranked = counted.into_iter().map(|(one, spot)| {
            let beside = if linked.contains(one) {
                pulls.beside
            } else {
                0.0
            };
            let rank = pulls.rank.mul_add(scale.scale(spot.rank()), beside);
            (one.clone(), spot.found + rank)
        });
        best_first(ranked.collect(), most)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::{LITTLE, Pulls, ROUNDS, SEEDS, STAYS, Spread};
    use crate::Scored;

    /// Where the links of each lead.
    type Graph = BTreeMap<u32, Vec<u32>>;

    /// A graph with each of `links`, both ways.
    fn graph(links: &[(u32, u32)]) -> Graph {
        let mut graph = Graph::new();
        for (one, other) in links {
            graph.entry(*one).or_default().push(*other);
            graph.entry(*other).or_default().push(*one);
        }
        graph
    }

    /// `found`, spread over `graph` so many `rounds`, and how many links were told of.
    fn spread(
        graph: &Graph,
        (found, reach): (&[Scored<u32>], Option<u8>),
        rounds: usize,
    ) -> (Spread<u32>, usize) {
        let mut spread = Spread::of(found, reach);
        let mut told = 0;
        for _ in 0..rounds {
            let asks: Vec<_> = spread.asks().map(|(one, most)| (*one, most)).collect();
            for (one, most) in asks {
                let links = graph.get(&one).into_iter().flatten().copied();
                let links: Vec<_> = links.take(usize::try_from(most).unwrap()).collect();
                told = links.len().saturating_add(told);
                spread.tell(&one, most, links);
            }
            spread.pass();
        }
        (spread, told)
    }

    /// The page rank of each, as every link of `graph` comes to.
    fn whole(graph: &Graph, seeds: &[(u32, f64)]) -> BTreeMap<u32, f64> {
        let mut rank: BTreeMap<u32, f64> = seeds.iter().copied().collect();
        for _ in 0..200 {
            let mut next: BTreeMap<_, _> = seeds
                .iter()
                .map(|(one, held)| (*one, STAYS * held))
                .collect();
            let passed = rank.iter().flat_map(|(one, held)| {
                let links = &graph[one];
                let count = f64::from(u32::try_from(links.len()).unwrap());
                let share = (1.0 - STAYS) * held / count;
                links.iter().map(move |to| (*to, share))
            });
            for (to, share) in passed {
                *next.entry(to).or_default() += share;
            }
            rank = next;
        }
        rank
    }

    fn is(ranked: &[Scored<u32>], wanted: &[Scored<u32>]) {
        let is_same = ranked.len() == wanted.len()
            && ranked
                .iter()
                .zip(wanted)
                .all(|((one, score), (other, of))| one == other && (score - of).abs() < 1e-9);
        assert!(is_same, "{ranked:?}, not {wanted:?}");
    }

    #[test]
    fn what_is_linked_to_more_of_what_was_found_is_better() {
        let graph = graph(&[(1, 10), (2, 10), (2, 11), (10, 20)]);
        let (spread, _) = spread(&graph, (&[(1, 0.9), (2, 0.8)], Some(1)), 1);
        let reached: Vec<_> = spread.reached().copied().collect();
        assert_eq!(reached, [1, 2, 10, 11]);
        let pulls = Pulls::default();
        let ranked = spread.ranked(|one| *one >= 10, pulls, 9);
        is(&ranked, &[(10, 1.3), (11, 0.3)]);
        is(&spread.ranked(|one| *one >= 10, pulls, 1), &[(10, 1.3)]);
        assert_eq!(
            [pulls.rank(), pulls.beside()].map(f64::to_bits),
            [1.0, 0.3].map(f64::to_bits)
        );
        let others = Pulls::new(2.0, 0.5).unwrap();
        assert_eq!(
            [others.rank(), others.beside()].map(f64::to_bits),
            [2.0, 0.5].map(f64::to_bits)
        );
        // What was found counts as well as it was, whatever is linked to it.
        let found_alone = Pulls::new(0.0, 0.0).unwrap();
        let early = spread.ranked(|one| *one < 11, found_alone, 9);
        is(&early, &[(1, 1.0), (2, 0.05), (10, 0.0)]);
    }

    #[test]
    fn nothing_is_passed_on_from_further_than_it_may() {
        let graph = graph(&[(1, 2), (2, 3), (3, 4), (4, 5)]);
        for (reach, last) in [(Some(1), 2), (Some(2), 3), (None, 5)] {
            let (spread, _) = spread(&graph, (&[(1, 1.0)], reach), ROUNDS);
            assert_eq!(spread.reached().max(), Some(&last), "{reach:?}");
        }
    }

    #[test]
    fn one_of_the_best_passes_on_over_many_links_and_others_over_few() {
        let hub = |of: u32| (0..6_000).map(move |to| (of, 10_000 + to));
        // What is found passes it on, though that is little for each.
        let found: Vec<_> = (1..=20).map(|one| (one, 1.0)).collect();
        let (by_one, _) = spread(&graph(&hub(1).collect::<Vec<_>>()), (&found, None), 1);
        assert_eq!(by_one.reached().count(), 6_020);
        // What comes second in line does not, and not all its links are told of.
        let links: Vec<_> = hub(30).chain([(1, 30)]).collect();
        let (by_other, told) = spread(&graph(&links), (&found, None), 2);
        assert_eq!(by_other.reached().count(), 21);
        assert!((0.05 * 0.85 / LITTLE - f64::from(u32::try_from(told).unwrap())).abs() < 5.0);
    }

    #[test]
    fn too_many_links_pass_nothing_on() {
        for (count, reached) in [(10_000, 10_001), (10_001, 1)] {
            let links: Vec<_> = (0..count).map(|to| (1, 10 + to)).collect();
            let (spread, _) = spread(&graph(&links), (&[(1, 1.0)], None), 1);
            assert_eq!(spread.reached().count(), reached, "{count}");
        }
    }

    #[test]
    fn only_the_best_begin() {
        let found: Vec<_> = (0..30).map(|one| (one, f64::from(30 - one))).collect();
        let links: Vec<_> = (0..30).map(|one| (one, 100 + one)).collect();
        let (spread, _) = spread(&graph(&links), (&found, None), 1);
        let last = spread.reached().max().copied();
        assert_eq!(last, Some(100 + u32::try_from(SEEDS).unwrap() - 1));
        assert_eq!(
            spread.ranked(|one| *one < 100, Pulls::default(), 99).len(),
            30
        );
    }

    #[test]
    fn a_pull_is_no_less_than_nothing() {
        for (rank, beside, is_any) in [
            (0.0, 0.0, true),
            (5.0, 0.5, true),
            (-0.1, 0.5, false),
            (0.5, -0.1, false),
            (f64::NAN, 0.0, false),
            (0.0, f64::INFINITY, false),
        ] {
            assert_eq!(
                Pulls::new(rank, beside).is_some(),
                is_any,
                "{rank}, {beside}"
            );
        }
    }

    #[test]
    fn nothing_found_comes_to_nothing() {
        let (spread, told) = spread(&Graph::new(), (&[], None), ROUNDS);
        assert_eq!((spread.reached().count(), told), (0, 0));
        assert_eq!(spread.ranked(|_| true, Pulls::default(), 9), []);
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, ..ProptestConfig::default() })]

        /// After many rounds it is the page rank of the whole graph but for the little that is
        /// not passed on, and nothing of it is ever lost.
        #[test]
        fn it_comes_to_the_page_rank_of_the_whole_graph(
            links in prop::collection::vec((0_u32..12, 0_u32..12), 1..40),
        ) {
            let graph = graph(&links);
            let seeds: Vec<_> = graph.keys().take(3).copied().collect();
            let found: Vec<_> = seeds.iter().map(|one| (*one, 1.0)).collect();
            let share = 1.0 / f64::from(u32::try_from(seeds.len()).unwrap());
            let seeds: Vec<_> = seeds.into_iter().map(|one| (one, share)).collect();
            let (spread, _) = spread(&graph, (&found, None), 200);
            let held: f64 = spread.spots.values().map(|spot| spot.held + spot.kept).sum();
            prop_assert!((held - 1.0).abs() < 1e-9, "{held}");
            for (one, rank) in whole(&graph, &seeds) {
                let near = spread.spots[&one].rank();
                prop_assert!((near - rank).abs() < 1e-2, "{one}: {near}, not {rank}");
            }
        }
    }
}
