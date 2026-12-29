//! What someone writes who does not see all: what is hidden is as if it were
//! not there, and stays as it is.

mod scenes;

use std::collections::BTreeMap;

use oleaph_gql::{Allowed, Broken, Extent, Fault, Name, Permit, Right, Selected, Text};
use proptest::collection::vec;
use proptest::prelude::*;

use super::{Allowance, allowances, edges, left, nodes};
use crate::graph::{Failed, Held};
use crate::made_up::edits::{edits, sights, sorted};
use crate::made_up::model::Drawing;
use crate::made_up::model_of_edits::{ComesTo, Edit, Model};
use crate::made_up::{EDGE_LABELS, NODE_LABELS, drawings, held, held_as};

/// All that there is to write in a made-up graph, by its names.
fn all_writes() -> Vec<Permit> {
    let all = NODE_LABELS.map(nodes).into_iter();
    let all = all.chain(EDGE_LABELS.map(edges));
    let all = all.chain([Selected::AllNodes, Selected::AllEdges]);
    let rights = |of: Selected| {
        let rights = [
            Right::Create(Extent::All),
            Right::Update(Extent::All),
            Right::Delete,
        ];
        rights.map(|right| Permit::new(of.clone(), right))
    };
    all.flat_map(rights).collect()
}

/// What nobody but one who sees all may be told of `held`: each node by its
/// `id`, with all it has, for those of `ids`.
fn nodes_of(held: &Held, ids: &[i64]) -> Vec<Vec<Option<i64>>> {
    let all = held.gql(&sights()[0], &BTreeMap::new()).unwrap();
    let mut all = sorted(&all);
    all.retain(|row| row[0].is_some_and(|id| ids.contains(&id)));
    all
}

/// Whether `right` is to read the `x` of something.
fn reads_x(right: &Right) -> bool {
    let of_x = Extent::Property(Name::new("x").unwrap());
    [Extent::All, of_x].map(Right::Read).contains(right)
}

/// Has whoever has `allowance` carry out `edit` in `drawing`, and someone who
/// sees all do so in what is left of it for them.
fn check(drawing: &Drawing, allowance: &Allowance, edit: &Edit) -> Result<(), TestCaseError> {
    let (left, places) = left(drawing, allowance);
    let mut model = Model::of(&left);
    let _wanted = model.edit(edit);
    if model.comes_to() == ComesTo::OneOfSeveral {
        return Ok(());
    }
    let id = |place: usize| i64::try_from(place).unwrap();
    let hidden = (0..drawing.spots.len()).filter(|place| !places.contains(place));
    let hidden: Vec<_> = hidden.map(id).collect();
    let whole = held(drawing);
    let gone = held_as(&left, places.into_iter().map(id));

    let allowed = allowance.allowed();
    let is_named = allowed.iter().any(|permit| reads_x(permit.right()));
    let allowed: Allowed = allowed.iter().cloned().chain(all_writes()).collect();
    for sight in sights() {
        let text = format!("{} {sight}", edit.text());
        let mut after = whole.clone();
        let wanted = gone.clone().edit(&text, &BTreeMap::new());
        let told = after.edits_as(&allowed, &[Text::gql(&text)], &BTreeMap::new());
        match (wanted, told) {
            (Ok((wanted, _)), Ok((told, _))) => {
                prop_assert_eq!(sorted(&told[0]), sorted(&wanted), "{}", text);
            }
            (Err(Failed::Broken(Broken::Fault(_))), Err(Failed::Broken(Broken::Fault(_)))) => {}
            // Where nothing has an `x`, that of a node is null and not read,
            // also once the node is gone.
            (Err(Failed::Broken(Broken::Fault(Fault::Gone))), Ok(_)) if !is_named => {}
            (wanted, told) => {
                let said = format!("{text}\n  wanted: {wanted:?}\n  told: {told:?}");
                return Err(TestCaseError::fail(said));
            }
        }
        let [had, has] = [&whole, &after].map(|held| nodes_of(held, &hidden));
        prop_assert_eq!(had, has, "after {}", &text);
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 96,
        max_shrink_time: 10_000,
        ..ProptestConfig::default()
    })]

    //= docs/queries.md#changing-the-graph
    //# A statement that replaces all properties leaves the hidden ones as they
    //# are.
    #[test]
    fn what_is_hidden_stays_and_is_as_if_it_were_gone(
        drawing in drawings(),
        allowed in allowances(),
        edits in vec(edits(), 8),
    ) {
        for edit in edits.iter().filter(|edit| !edit.clauses.is_empty()) {
            check(&drawing, &allowed, edit)?;
        }
    }
}
