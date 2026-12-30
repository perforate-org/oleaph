//! Edits made up at random over graphs made up at random, which come to
//! what a plain model of them comes to.

use std::collections::BTreeMap;

use oleaph_gql::{Answer, Broken, Sharing};
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;

use super::model_of_edits::{At, Clause, ComesTo, Edit, Found, Model, Worth};
use super::{EDGE_LABELS, NODE_LABELS, drawings, held, number};
use crate::graph::{Failed, Held};

/// How many nodes or edges a graph has when it is not edited again.
const MOST_SEEN: usize = 24;

/// How many rows a query may hold at once.
const MOST_ROWS: usize = 1 << 20;

/// The queries for what [`seen`] says.
pub(super) fn sights() -> [String; 3] {
    let is = |what: &str| format!("CASE WHEN {what} THEN 1 ELSE 0 END");
    let [a, b] = NODE_LABELS.map(|label| is(&format!("p IS LABELED {label}")));
    let label = is(&format!("r IS LABELED {}", EDGE_LABELS[0]));
    let columns = format!("p.id, p.x, {label} AS label, r.x AS weight, q.id, q.x");
    [
        format!("MATCH (p) RETURN p.id, p.x, {a} AS one, {b} AS other"),
        format!("MATCH (p)-[r]->(q) RETURN {columns}"),
        // An index tells of these.
        format!(
            "MATCH (q)<-[r:{}]-(p) WHERE r.x >= 1 RETURN {columns}",
            EDGE_LABELS[0]
        ),
    ]
}

/// What `model` has, and of its edges those that the last of [`sights`] wants.
fn seen(model: &Model) -> [Vec<Vec<Option<i64>>>; 3] {
    let [nodes, edges] = model.seen();
    let mut heavy = edges.clone();
    heavy.retain(|row| row[2] == Some(1) && row[3] >= Some(1));
    [nodes, edges, heavy]
}

pub(super) fn sorted(answer: &Answer) -> Vec<Vec<Option<i64>>> {
    let rows = answer.rows().iter();
    let mut rows: Vec<Vec<_>> = rows.map(|row| row.iter().map(number).collect()).collect();
    rows.sort();
    rows
}

pub(super) fn edits() -> impl Strategy<Value = Edit> {
    let at = || prop::sample::select(vec![At::A, At::A, At::B, At::New]);
    let worth = move || {
        prop_oneof![
            1 => Just(Worth::Null),
            2 => (0_i64..3).prop_map(Worth::Number),
            2 => (at(), 0_i64..2).prop_map(|(at, more)| Worth::More(at, more)),
        ]
    };
    let label = || prop::sample::select(NODE_LABELS.to_vec());
    let edge = || prop::sample::select(EDGE_LABELS.to_vec());
    let write = move || option::weighted(0.3, (at(), worth()));
    let clause = prop_oneof![
        3 => (label(), worth()).prop_map(|(label, x)| Clause::Node(label, x)),
        3 => (at(), edge(), at(), worth())
            .prop_map(|(from, of, to, x)| Clause::Edge(from, of, to, x)),
        3 => (option::of((at(), edge())), label(), worth(), write(), write())
            .prop_map(|(from, label, x, made, met)| Clause::Merge { from, label, x, made, met }),
        3 => (at(), edge(), at(), worth()).prop_map(|(from, of, to, x)| Clause::Tie(from, of, to, x)),
        3 => worth().prop_map(Clause::Weigh),
        3 => (at(), worth(), option::weighted(0.3, (at(), worth())))
            .prop_map(|(at, x, more)| Clause::Set(at, x, more)),
        1 => (at(), worth()).prop_map(|(at, x)| Clause::Whole(at, x)),
        1 => (at(), label()).prop_map(|(at, label)| Clause::Label(at, label)),
        1 => (at(), label()).prop_map(|(at, label)| Clause::Unlabel(at, label)),
        2 => (at(), at()).prop_map(|(keep, other)| Clause::Join(keep, other)),
        1 => at().prop_map(Clause::Detach),
        1 => at().prop_map(Clause::Delete),
        1 => Just(Clause::Unlink),
        1 => (at(), 1_i64..4).prop_map(|(at, most)| Clause::Filter(at, most)),
    ];
    let found = prop::sample::select(vec![Found::Nodes, Found::Edges, Found::Maybe]);
    let least = option::weighted(0.3, 0_i64..3);
    (found, least, vec(clause, 1..=6)).prop_map(|(found, least, clauses)| {
        // Those that name what is not bound are left out.
        let mut edit = Edit {
            found,
            least,
            clauses: Vec::new(),
        };
        for next in clauses {
            edit.clauses.push(next);
            if !edit.is_sound() {
                let _unsound = edit.clauses.pop();
            }
        }
        edit
    })
}

/// Carries out `edit` in the graph and in the model of it.
fn check(held: &mut Held, model: &mut Model, edit: &Edit) -> Result<(), TestCaseError> {
    let mut after = model.clone();
    let wanted = after.edit(edit);
    if after.comes_to() == ComesTo::OneOfSeveral {
        return Ok(());
    }
    for (sight, seen) in sights().iter().zip(seen(&after)) {
        let mut copy = held.clone();
        let text = format!("{} {sight}", edit.text());
        match (&wanted, copy.edit(&text, &BTreeMap::new())) {
            (Ok(left), Ok((answer, _changes))) => {
                // Each row that is left sees all of the graph.
                let seen = seen.into_iter();
                let seen: Vec<_> = seen.flat_map(|row| vec![row; *left]).collect();
                prop_assert_eq!(sorted(&answer), seen, "{}", text);
            }
            (Err(_), Err(Failed::Broken(Broken::Fault(_)))) => {}
            // Each row that is left would see all of a graph that they made large.
            (Ok(left), Err(Failed::Broken(Broken::TooMany)))
                if left.saturating_mul(seen.len()) > MOST_ROWS => {}
            (wanted, found) => {
                return Err(TestCaseError::fail(format!(
                    "{text}\n  wanted: {wanted:?}\n  found: {found:?}"
                )));
            }
        }
    }
    let text = edit.text();
    let done = held.edit(&text, &BTreeMap::new());
    prop_assert_eq!(done.is_ok(), wanted.is_ok(), "{}", &text);
    prop_assert!(held.is_indexed_right(), "after {}", &text);
    if wanted.is_ok() {
        *model = after;
    }
    for (sight, seen) in sights().iter().zip(seen(model)) {
        let answer = held.gql(sight, &BTreeMap::new());
        let answer = answer.map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert_eq!(sorted(&answer), seen, "after {}", &text);
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        // A failure is told in time, if not at its smallest.
        max_shrink_time: 10_000,
        ..ProptestConfig::default()
    })]

    #[test]
    fn made_up_edits_come_to_what_the_model_comes_to(
        drawing in drawings(),
        edits in vec(edits(), 1..=4),
    ) {
        let mut held = held(&drawing);
        for label in NODE_LABELS.into_iter().chain(EDGE_LABELS) {
            held = held.indexed([label, "x"], Sharing::Many);
        }
        held = held.ready();
        let mut model = Model::of(&drawing);
        for edit in edits.iter().filter(|edit| !edit.clauses.is_empty()) {
            // Edits of all there is make a graph large in no time.
            if model.seen().iter().any(|seen| seen.len() > MOST_SEEN) {
                break;
            }
            check(&mut held, &mut model, edit)?;
        }
    }
}
