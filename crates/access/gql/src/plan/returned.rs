//! Which places of a row come to the answer as they are, so that what the
//! answer shows of them can be read before it is made.

use std::collections::BTreeSet;

use leaph_gql::ast::AggregateFunc;

use super::expr::{Expr, Fold, Function};
use super::{Slot, Step};

/// The places whose elements may be in what `expr` is.
fn passed(expr: &Expr) -> BTreeSet<Slot> {
    let all = |parts: &mut dyn Iterator<Item = &Expr>| parts.flat_map(passed).collect();
    match expr {
        Expr::Bound(slot) => BTreeSet::from([*slot]),
        Expr::Apply(Function::List, parts) | Expr::Coalesce(parts) => all(&mut parts.iter()),
        Expr::Record(fields) => all(&mut fields.iter().map(|(_, value)| value)),
        Expr::Case(cases, last) => {
            let results = cases.iter().map(|(_, result)| result);
            all(&mut results.chain([&**last]))
        }
        Expr::Let(slot, parts) => {
            let [value, body] = &**parts;
            let mut places = passed(body);
            if places.remove(slot) {
                places.extend(passed(value));
            }
            places
        }
        Expr::Constant(_)
        | Expr::Property(..)
        | Expr::Labeled(..)
        | Expr::And(_)
        | Expr::Or(_)
        | Expr::Each(..)
        | Expr::Apply(..)
        | Expr::Cast(..) => BTreeSet::new(),
    }
}

/// The places whose elements may be in what `fold` makes.
fn collected(fold: &Fold) -> BTreeSet<Slot> {
    let value = fold.value.as_ref();
    let value = value.filter(|_| fold.function == AggregateFunc::Collect);
    value.map(passed).unwrap_or_default()
}

/// The places whose elements may be in what `step` puts in `slot`, if it
/// does.
fn put(step: &Step, slot: Slot) -> Option<BTreeSet<Slot>> {
    if let Step::Let(to, value)
    | Step::Unnest {
        entry: to,
        list: value,
        ..
    } = step
    {
        (*to == slot).then(|| passed(value))
    } else if let Step::Fold { folds, .. } = step {
        let fold = folds.iter().find(|(to, _)| *to == slot);
        fold.map(|(_, fold)| collected(fold))
    } else if let Step::Project(columns, _) = step {
        let column = columns.iter().find(|(to, _)| *to == slot);
        Some(column.map(|(_, value)| passed(value)).unwrap_or_default())
    } else {
        None
    }
}

/// The places of the rows before `steps` whose elements may be in the places
/// `after` them.
pub(crate) fn before(steps: &[Step], after: BTreeSet<Slot>) -> BTreeSet<Slot> {
    steps.iter().rev().fold(after, |after, step| {
        let after = after.into_iter();
        let from = after.flat_map(|slot| put(step, slot).unwrap_or_else(|| BTreeSet::from([slot])));
        from.collect()
    })
}
