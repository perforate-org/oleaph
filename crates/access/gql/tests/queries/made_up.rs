//! Queries made up at random over graphs made up at random, answered as
//! the model answers them.

mod cheapest;
mod edits;
pub(crate) mod model;
mod model_of_edits;
mod parted;
mod shortest;
mod viewed;
mod walks;

use std::collections::BTreeMap;

use oleaph_gql::{Answer, Carried, Fragment, Named, Question, Sharing, Value};
use proptest::collection::{btree_set, vec};
use proptest::option;
use proptest::prelude::*;

use self::model::{Asked, Condition, Drawing, Leap, Mode, Order, Row, Shape, Spot, Wanted, Way};
use crate::graph::{Held, Link, Node, name};

pub(crate) const NODE_LABELS: [&str; 2] = ["A", "B"];
pub(crate) const EDGE_LABELS: [&str; 2] = ["R", "S"];

/// Queries that may match more often than this are not asked: a query has
/// only so many rows at once.
pub(crate) const MOST_MATCHES: usize = 1 << 18;

pub(crate) fn drawings() -> impl Strategy<Value = Drawing> {
    let label = prop::sample::select(NODE_LABELS.to_vec());
    let spot = (btree_set(label, 0..=2), option::weighted(0.8, 0_i64..3));
    let spots = vec(spot.prop_map(|(labels, x)| Spot { labels, x }), 1..=5);
    spots.prop_flat_map(|spots| {
        let ends = 0..spots.len();
        let line = (
            ends.clone(),
            prop::sample::select(EDGE_LABELS.to_vec()),
            ends,
        );
        vec(line, 0..=7).prop_map(move |lines| Drawing {
            spots: spots.clone(),
            lines,
        })
    })
}

fn leaps() -> impl Strategy<Value = Leap> {
    let label = option::of(prop::sample::select(EDGE_LABELS.to_vec()));
    let way = prop::sample::select(vec![Way::Out, Way::In, Way::Either]);
    let times = option::weighted(0.3, (0_usize..=2, 0_usize..=1));
    (label, way, times).prop_map(|(label, way, times)| Leap {
        label,
        way,
        times: times.map(|(least, more)| (least, (least + more).max(1))),
    })
}

/// Conditions of a pattern of `nodes` nodes.
fn conditions(nodes: usize) -> impl Strategy<Value = Condition> {
    let plain = prop_oneof![
        (0..nodes).prop_map(Condition::IsNull),
        (0..nodes, 0_i64..4).prop_map(|(node, most)| Condition::Less(node, most)),
        (0..nodes, -1_i64..3).prop_map(|(node, least)| Condition::Above(node, least)),
        (0..nodes, 0_i64..3).prop_map(|(node, x)| Condition::Is(node, x)),
        (0..nodes, 0..nodes).prop_map(|(one, other)| Condition::Equal(one, other)),
    ];
    plain.prop_recursive(2, 6, 2, |part| {
        prop_oneof![
            part.clone().prop_map(|not| Condition::Not(Box::new(not))),
            (part.clone(), part.clone())
                .prop_map(|(one, other)| Condition::And(Box::new(one), Box::new(other))),
            (part.clone(), part)
                .prop_map(|(one, other)| Condition::Or(Box::new(one), Box::new(other))),
        ]
    })
}

fn wants() -> impl Strategy<Value = Wanted> {
    let order = prop::sample::select(vec![Order::Up, Order::Down]);
    prop_oneof![
        2 => Just(Wanted::Matches),
        1 => Just(Wanted::Distinct),
        1 => (order.clone(), 0_usize..2, 0_usize..4)
            .prop_map(|(order, skip, most)| Wanted::DistinctOrdered { order, skip, most }),
        2 => (order, 0_usize..3, 0_usize..6)
            .prop_map(|(order, skip, most)| Wanted::Ordered { order, skip, most }),
        2 => Just(Wanted::Grouped),
        2 => Just(Wanted::Counted),
        1 => Just(Wanted::CountedBy),
        1 => Just(Wanted::Reached),
    ]
}

/// How many hops a pattern has, and whether it ends where it began.
fn chains() -> impl Strategy<Value = (usize, Shape)> {
    prop::sample::select(vec![
        (0, Shape::Open),
        (1, Shape::Open),
        (2, Shape::Open),
        (1, Shape::Closed),
        (2, Shape::Closed),
        (3, Shape::Closed),
    ])
}

pub(crate) fn queries() -> impl Strategy<Value = Asked> {
    chains().prop_flat_map(|(hops, shape)| {
        let label = option::weighted(0.3, prop::sample::select(NODE_LABELS.to_vec()));
        let mode = prop::sample::select(vec![Mode::Repeatable, Mode::Different]);
        let pattern = (mode, vec(label, hops + 1), vec(leaps(), hops));
        let nodes = if shape == Shape::Open { hops + 1 } else { hops };
        let condition = option::of(conditions(nodes));
        let rest = (condition, option::weighted(0.3, leaps()), wants());
        (pattern, rest).prop_map(move |(pattern, rest)| Asked {
            mode: pattern.0,
            labels: pattern.1,
            leaps: pattern.2,
            shape,
            condition: rest.0,
            optional: rest.1,
            wanted: rest.2,
        })
    })
}

/// `value`, a number or nothing.
pub(crate) fn number(value: &Value) -> Option<i64> {
    if *value == Value::Null {
        return None;
    }
    let number = value
        .as_i128()
        .unwrap_or_else(|| panic!("a number: {value:?}"));
    Some(i64::try_from(number).unwrap())
}

/// The rows of `answer` to `asked`, in order if it wants none.
pub(crate) fn table(asked: &Asked, answer: &Answer) -> Vec<Row> {
    let rows = answer.rows().iter();
    let mut rows: Vec<Row> = rows.map(|row| row.iter().map(number).collect()).collect();
    if !asked.is_ordered() {
        rows.sort();
    }
    rows
}

/// The graph that `drawing` shows.
pub(crate) fn held(drawing: &Drawing) -> Held {
    held_as(drawing, 0_i64..)
}

/// As [`held`], its nodes with these for ids.
pub(crate) fn held_as(drawing: &Drawing, ids: impl IntoIterator<Item = i64>) -> Held {
    let nodes: Vec<_> = ids
        .into_iter()
        .zip(&drawing.spots)
        .map(|(id, spot)| {
            let x = spot.x.map(|x| ("x", Value::Int64(x)));
            let id = ("id", Value::Int64(id));
            Node {
                labels: spot.labels.iter().copied().collect(),
                properties: x.into_iter().chain([id]).collect(),
            }
        })
        .collect();
    let links = drawing.lines.iter();
    let links: Vec<_> = links
        .map(|(from, label, to)| Link {
            from: *from,
            label,
            to: *to,
        })
        .collect();
    let labels = NODE_LABELS.map(|label| Named::NodeLabel(name(label)));
    let edges = EDGE_LABELS.map(|label| Named::EdgeLabel(name(label)));
    let properties = ["id", "x"].map(|property| Named::Property(name(property)));
    let names: Vec<_> = labels.into_iter().chain(edges).chain(properties).collect();
    Held::new(&names, &nodes, &links)
}

/// What tables say of the graph of [`tidy`].
const TABLES: [&str; 4] = [
    "CREATE TABLE \"A\" (id BIGINT PRIMARY KEY, x BIGINT)",
    "CREATE TABLE \"B\" (id BIGINT PRIMARY KEY, x BIGINT)",
    "CREATE EDGE TABLE \"R\" (FROM \"A\" TO \"A\")",
    "CREATE EDGE TABLE \"S\" (FROM \"A\" TO \"B\")",
];

/// `drawing`, each end of its lines with the label that [`TABLES`] ask for.
fn tidy(mut drawing: Drawing) -> Drawing {
    for (from, label, to) in &drawing.lines {
        let ends = [(from, "A"), (to, if *label == "R" { "A" } else { "B" })];
        for (end, carried) in ends {
            let _is_new = drawing.spots[*end].labels.insert(carried);
        }
    }
    drawing
}

/// Asks `all` of the graph that `drawing` shows, whose tables say what lies
/// where.
fn check_declared(drawing: &Drawing, all: &[Asked]) -> Result<(), TestCaseError> {
    let mut held = held(drawing);
    for table in TABLES {
        let declared = held.define(table);
        declared.map_err(|error| TestCaseError::fail(format!("{table}: {error}")))?;
    }
    for asked in all {
        if asked.most_matches(drawing) <= MOST_MATCHES {
            answers(&held, drawing, asked)?;
        }
    }
    Ok(())
}

/// Asks `all` of `drawing`, one after another.
fn check(drawing: &Drawing, all: &[Asked]) -> Result<(), TestCaseError> {
    let plain = held(drawing);
    let indexed = NODE_LABELS.into_iter().fold(held(drawing), |held, label| {
        held.indexed([label, "x"], Sharing::Many)
    });
    let indexed = indexed.ready();
    let both = |asked| [(&plain, asked), (&indexed, asked)];
    let few = |asked: &&Asked| asked.most_matches(drawing) <= MOST_MATCHES;
    for (held, asked) in all.iter().filter(few).flat_map(both) {
        answers(held, drawing, asked)?;
    }
    Ok(())
}

/// Asks `asked` of `held`, which `drawing` shows, on one shard and more.
fn answers(held: &Held, drawing: &Drawing, asked: &Asked) -> Result<(), TestCaseError> {
    let text = asked.to_string();
    let answer = held.gql(&text, &BTreeMap::new());
    let answer = answer.map_err(|error| TestCaseError::fail(format!("{text}: {error}")))?;
    let rows = table(asked, &answer);
    let mut wanted = asked.answer(drawing);
    if !asked.is_ordered() {
        wanted.sort();
    }
    prop_assert_eq!(&rows, &wanted, "{}", &text);
    let spread = held.spread(&text, &BTreeMap::new());
    let spread = spread.map_err(|error| TestCaseError::fail(format!("{text}: {error}")))?;
    prop_assert_eq!(
        table(asked, &spread),
        wanted.clone(),
        "{} on two shards",
        &text
    );
    let gathered = held.gathered(&text, &BTreeMap::new());
    let gathered = gathered.map_err(|error| TestCaseError::fail(format!("{text}: {error}")))?;
    prop_assert_eq!(table(asked, &gathered), wanted, "{} on one shard", text);
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        // A failure is told in time, if not at its smallest.
        max_shrink_time: 10_000,
        ..ProptestConfig::default()
    })]

    #[test]
    fn made_up_queries_are_answered_as_the_model_answers_them(
        drawing in drawings(),
        asked in vec(queries(), 24),
    ) {
        check(&drawing, &asked)?;
    }

    #[test]
    fn made_up_queries_of_tables_are_answered_as_the_model_answers_them(
        drawing in drawings().prop_map(tidy),
        asked in vec(queries(), 24),
    ) {
        check_declared(&drawing, &asked)?;
    }

    #[test]
    fn any_bytes_are_a_fragment_or_none(bytes in vec(any::<u8>(), 0..64)) {
        let _fragment = Fragment::decode(&bytes);
        let _carried = Carried::decode(&bytes);
        let _question = Question::decode(&bytes);
    }
}
