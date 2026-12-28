//! Shortest paths over graphs made up at random are those that are shortest
//! of all the walks that there are.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter};

use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;

use crate::made_up::model::{Condition, Drawing, Leap, Row, Way};
use crate::made_up::{EDGE_LABELS, NODE_LABELS, conditions, drawings, held, number};

/// Which paths are kept of those between two nodes.
#[derive(Debug, Clone, Copy)]
enum Kept {
    Any,
    All,
    First(usize),
    /// All paths of the shortest lengths, this many.
    Lengths(usize),
}

impl Display for Kept {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("ANY SHORTEST"),
            Self::All => f.write_str("ALL SHORTEST"),
            Self::First(most) => write!(f, "SHORTEST {most}"),
            Self::Lengths(most) => write!(f, "SHORTEST {most} GROUP"),
        }
    }
}

impl Kept {
    /// How long the paths are that it keeps of those `lengths` long.
    fn of(self, mut lengths: Vec<usize>) -> Vec<usize> {
        lengths.sort_unstable();
        let (paths, different) = match self {
            Self::Any => (1, 1),
            Self::All => (usize::MAX, 1),
            Self::First(most) => (most, usize::MAX),
            Self::Lengths(most) => (usize::MAX, most),
        };
        let shortest: BTreeSet<_> = lengths.iter().copied().collect();
        let shortest: BTreeSet<_> = shortest.into_iter().take(different).collect();
        let kept = lengths.into_iter().filter(|one| shortest.contains(one));
        kept.take(paths).collect()
    }
}

#[derive(Debug, Clone)]
struct Asked {
    kept: Kept,
    labels: [Option<&'static str>; 2],
    leap: Leap,
    bound: Bound,
    condition: Option<Condition>,
}

/// Whether a pattern says how long a path is at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bound {
    Most,
    None,
}

impl Display for Asked {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let [begin, end] = self.labels.map(|label| {
            let label = label.map(|label| format!(":{label}"));
            label.unwrap_or_default()
        });
        write!(f, "MATCH p = {} (a{begin})", self.kept)?;
        match (self.bound, self.leap.times) {
            (Bound::None, Some((least, _))) => {
                let once = Leap {
                    times: None,
                    ..self.leap.clone()
                };
                write!(f, "{once}{{{least},}}")?;
            }
            _ => write!(f, "{}", self.leap)?,
        }
        write!(f, "(b{end})")?;
        if let Some(condition) = &self.condition {
            write!(f, " WHERE {condition}")?;
        }
        f.write_str(" RETURN a.id, b.id, path_length(p)")
    }
}

impl Asked {
    /// Its answer over `drawing`, in order.
    fn answer(&self, drawing: &Drawing) -> Vec<Row> {
        // No path takes an edge twice, so none is longer than this.
        let most = match (self.bound, self.leap.times) {
            (Bound::Most, Some((_, most))) => most.min(drawing.lines.len()),
            _ => drawing.lines.len(),
        };
        let least = self.leap.times.map_or(1, |(least, _)| least);
        let mut between: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
        for start in 0..drawing.spots.len() {
            let trails = self.leap.trails(drawing, start, most).into_iter();
            for (end, length) in trails.filter(|(_, length)| *length >= least) {
                between.entry((start, end)).or_default().push(length);
            }
        }
        let mut rows = Vec::new();
        for ((start, end), lengths) in between {
            let ends = [start, end];
            let carries = |(spot, label): (usize, Option<&str>)| {
                label.is_none_or(|label| drawing.spots[spot].labels.contains(label))
            };
            let x = |node: usize| drawing.spots[ends[node]].x;
            let holds = |condition: &Condition| condition.holds(&x) == Some(true);
            if ends.into_iter().zip(self.labels).all(carries)
                && self.condition.as_ref().is_none_or(holds)
            {
                let kept = self.kept.of(lengths).into_iter();
                let row = |length| [start, end, length].map(|one| i64::try_from(one).ok());
                rows.extend(kept.map(|length| row(length).to_vec()));
            }
        }
        rows.sort();
        rows
    }
}

fn asked() -> impl Strategy<Value = Asked> {
    let kept = prop_oneof![
        Just(Kept::Any),
        Just(Kept::All),
        (1_usize..4).prop_map(Kept::First),
        (1_usize..4).prop_map(Kept::Lengths),
    ];
    let node = || option::weighted(0.3, prop::sample::select(NODE_LABELS.to_vec()));
    let edge = option::of(prop::sample::select(EDGE_LABELS.to_vec()));
    let way = prop::sample::select(vec![Way::Out, Way::In, Way::Either]);
    let times = (0_usize..=3, 0_usize..=2);
    let leap = (edge, way, times).prop_map(|(label, way, (least, more))| Leap {
        label,
        way,
        times: Some((least, (least + more).max(1))),
    });
    let bound = prop::sample::select(vec![Bound::Most, Bound::None]);
    let condition = option::of(conditions(2));
    (kept, [node(), node()], leap, bound, condition).prop_map(
        |(kept, labels, leap, bound, condition)| {
            // Others need a most.
            let is_plain =
                matches!(kept, Kept::Any | Kept::All) && matches!(leap.times, Some((0 | 1, _)));
            Asked {
                kept,
                labels,
                leap,
                bound: if is_plain { bound } else { Bound::Most },
                condition,
            }
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        // A failure is told in time, if not at its smallest.
        max_shrink_time: 10_000,
        ..ProptestConfig::default()
    })]

    //= docs/queries.md#shortest-paths
    //# `ANY SHORTEST` finds one shortest path between two nodes, and `ALL
    //# SHORTEST` every path of that length.
    #[test]
    fn made_up_shortest_paths_are_the_shortest_there_are(
        drawing in drawings(),
        all in vec(asked(), 16),
    ) {
        let held = held(&drawing);
        for asked in all {
            let text = asked.to_string();
            let wanted = asked.answer(&drawing);
            for answer in [
                held.gql(&text, &BTreeMap::new()),
                held.spread(&text, &BTreeMap::new()),
            ] {
                let answer = answer
                    .map_err(|error| TestCaseError::fail(format!("{text}: {error}")))?;
                let rows = answer.rows().iter();
                let mut rows: Vec<Row> =
                    rows.map(|row| row.iter().map(number).collect()).collect();
                rows.sort();
                prop_assert_eq!(&rows, &wanted, "{}", &text);
            }
        }
    }
}
