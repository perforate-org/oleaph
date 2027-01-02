//! Which places of a row come to the answer as they are, so that what the
//! answer shows of them can be read before it is made.

use std::collections::BTreeSet;

use leaph_gql::ast::{AggregateFunc, WindowFunction};

use crate::plan::expr::{Expr, Fold, Function};
use crate::plan::{Slot, Step};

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
        Expr::Every(slot, parts) => {
            let [list, _, made] = &**parts;
            let mut places = passed(made);
            if places.remove(slot) {
                places.extend(passed(list));
            }
            places
        }
        Expr::Reduced(slots, parts) => {
            let mut places: BTreeSet<_> = parts.iter().flat_map(passed).collect();
            places.retain(|place| !slots.contains(place));
            places
        }
        Expr::Iterated(turns) => {
            let parts = [&turns.first, &turns.next].into_iter().flatten();
            let steps = turns.steps.iter().map(|step| &step.value);
            let parts = parts.chain(steps).chain([&turns.made]);
            let mut places: BTreeSet<_> = parts.flat_map(passed).collect();
            places.retain(|place| !turns.slots.contains(place));
            places
        }
        Expr::Constant(_)
        | Expr::Given(_)
        | Expr::Property(..)
        | Expr::Labeled(..)
        | Expr::Told(..)
        | Expr::And(_)
        | Expr::Or(_)
        | Expr::Each(..)
        | Expr::Apply(..)
        | Expr::Cast(..)
        | Expr::Local(..) => BTreeSet::new(),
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
    } else if let Step::Window(window) = step {
        let (_, made) = window.made.iter().find(|(to, _)| *to == slot)?;
        if let WindowFunction::Aggregate(fold) = &made.function {
            return Some(collected(fold));
        }
        let mut from = BTreeSet::new();
        made.function.for_each(|value| from.extend(passed(value)));
        Some(from)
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use leaph_gql::ast::{AggregateFunc, WindowFrame, WindowFunction};

    use super::before;
    use crate::plan::expr::{Expr, Fold};
    use crate::plan::window::{Made, Window};
    use crate::plan::{Repeats, Slot, Step};

    #[test]
    fn what_a_window_makes_of_values_passes_them_on() {
        let a = Slot::FIRST;
        let (b, c) = (a.next(), a.next().next());
        let from = |function, after| {
            let frame = WindowFrame::standard();
            let window = Step::Window(Box::new(Window {
                by: vec![Expr::Bound(a)],
                order: Vec::new(),
                first: None,
                made: vec![(c, Made { function, frame })],
            }));
            before(&[window], BTreeSet::from([after]))
        };
        let fold = |function| {
            WindowFunction::Aggregate(Fold {
                function,
                value: Some(Expr::Bound(b)),
                fraction: None,
                repeats: Repeats::Kept,
                filter: None,
                order: Vec::new(),
            })
        };
        let first = || WindowFunction::FirstValue(Expr::Bound(b));
        let of_b = BTreeSet::from([b]);
        assert_eq!(from(first(), c), of_b);
        assert_eq!(from(fold(AggregateFunc::Collect), c), of_b);
        assert!(from(fold(AggregateFunc::Count), c).is_empty());
        assert!(from(WindowFunction::RowNumber, c).is_empty());
        // Every other place is as it was.
        assert_eq!(from(first(), a), BTreeSet::from([a]));
    }

    #[test]
    fn what_a_list_is_reduced_to_passes_on_all_but_its_own_places() {
        let a = Slot::FIRST;
        let b = a.next();
        let sum = b.next();
        let entry = sum.next();
        let made = entry.next();
        let step = Expr::Coalesce(vec![Expr::Bound(sum), Expr::Bound(entry)]);
        let parts = [Expr::Bound(a), Expr::Bound(b), step];
        let reduced = Expr::Reduced([sum, entry], Box::new(parts));
        let steps = [Step::Let(made, reduced)];
        let from = before(&steps, BTreeSet::from([made]));
        assert_eq!(from, BTreeSet::from([a, b]));
    }
}
