//! What is made turn after turn, a value in each place.
//!
//! The record that goes from one turn to the next is taken apart, so that a turn
//! replaces what it changes and copies nothing else.

use std::collections::BTreeSet;

use crate::plan::Slot;
use crate::plan::expr::{Expr, Function, Turn, Turns, is_in_place, reads_outside};

/// What the second of `turn` comes to, turn after turn while the first is true, where `whole` is
/// what it came to before, at first `first`. `fields` are places for what is in a record.
pub(super) fn turns(
    (whole, fields): (Slot, Vec<Slot>),
    first: Expr,
    [goes_on, step]: [Expr; 2],
) -> Turns {
    let (steps, next) = unfolded(step);
    let mut turns = Turns {
        slots: vec![whole],
        first: vec![first],
        goes_on,
        steps: Vec::new(),
        next: vec![next],
        made: Expr::Bound(whole),
    };
    for (slot, value) in steps {
        turns.slots.push(slot);
        let spends = None;
        turns.steps.push(Turn { value, spends });
    }
    let mut turns = apart(&turns, whole, &fields).unwrap_or(turns);
    spend(&mut turns);
    turns
}

/// Notes which step of `turns` is the last that reads an array before there is another in its
/// place.
fn spend(turns: &mut Turns) {
    let mut later: BTreeSet<Slot> = turns.next.iter().flat_map(reads_outside).collect();
    for step in turns.steps.iter_mut().rev() {
        let array = lengthened(&step.value);
        step.spends = array.filter(|slot| turns.slots.contains(slot) && !later.contains(slot));
        later.extend(reads_outside(&step.value));
    }
}

/// The place of the array that `value` changes, maybe only where something is true.
fn lengthened(value: &Expr) -> Option<Slot> {
    #[expect(clippy::wildcard_enum_match_arm, reason = "nothing else changes one")]
    match value {
        Expr::Apply(Function::Postgres(function), arguments) => match arguments.as_slice() {
            [Expr::Bound(slot), ..] if is_in_place(*function) => Some(*slot),
            _ => None,
        },
        Expr::Case(cases, otherwise) => {
            let mut results = cases.iter().map(|(_, result)| result).chain([&**otherwise]);
            results.find_map(lengthened)
        }
        _ => None,
    }
}

/// What `step` works out before its end, each in a place, and that end.
fn unfolded(mut step: Expr) -> (Vec<(Slot, Expr)>, Expr) {
    let mut steps = Vec::new();
    while let Expr::Let(slot, parts) = step {
        let [value, body] = *parts;
        steps.push((slot, value));
        step = body;
    }
    (steps, step)
}

/// `turns` with what the record in `whole` has in `fields` instead; `None` unless it is always one
/// with the same fields, and only these are read.
fn apart(turns: &Turns, whole: Slot, fields: &[Slot]) -> Option<Turns> {
    let ([Expr::Record(first)], [Expr::Record(next)]) =
        (turns.first.as_slice(), turns.next.as_slice())
    else {
        return None;
    };
    let names = |record: &[(String, Expr)]| {
        let names = record.iter().map(|(name, _)| name.clone());
        names.collect::<Vec<_>>()
    };
    let known = names(first);
    if names(next) != known || known.len() != fields.len() {
        return None;
    }
    let places: Vec<_> = known.into_iter().zip(fields.iter().copied()).collect();
    let values = |record: &[(String, Expr)]| {
        let values = record.iter().map(|(_, value)| value.clone());
        values.collect::<Vec<_>>()
    };
    let others = turns.slots.iter().skip(1);
    let made = places.iter();
    let made = made.map(|(name, slot)| (name.clone(), Expr::Bound(*slot)));
    let mut apart = Turns {
        slots: fields.iter().chain(others).copied().collect(),
        first: values(first),
        goes_on: turns.goes_on.clone(),
        steps: turns.steps.clone(),
        next: values(next),
        made: Expr::Record(made.collect()),
    };
    let steps = apart.steps.iter_mut().map(|step| &mut step.value);
    let turn = steps.chain(&mut apart.next);
    for expr in turn.chain([&mut apart.goes_on]) {
        read_apart(expr, whole, &places);
        if reads_outside(expr).contains(&whole) {
            return None;
        }
    }
    Some(apart)
}

/// Has `expr` read what the record in `whole` has where `places` have it.
fn read_apart(expr: &mut Expr, whole: Slot, places: &[(String, Slot)]) {
    if let Expr::Property(of, property) = expr
        && **of == Expr::Bound(whole)
    {
        let place = places.iter().find(|(name, _)| **name == *property.name);
        if let Some((_, slot)) = place {
            *expr = Expr::Bound(*slot);
        }
        return;
    }
    for child in expr.children() {
        read_apart(child, whole, places);
    }
}
