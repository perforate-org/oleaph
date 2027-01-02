//! What is made turn after turn.

use std::cell::Cell;

use leaph_gql::Value;

use super::Sight;
use crate::plan::Slot;
use crate::plan::expr::{Expr, Turns};
use crate::row::{Held, Row};
use crate::run::facts::gathered::weight::Weigh as _;
use crate::run::fault::Fault;

/// How many turns loops made that are to come to an end.
#[derive(Debug, Default)]
pub(crate) struct Toil(Cell<u32>);

impl Toil {
    /// The most of them: with so little in each that they take a few seconds.
    const MOST: u32 = 10_000_000;

    /// Counts another turn.
    pub(crate) fn turn(&self) -> Result<(), Fault> {
        let turns = self.0.get().saturating_add(1);
        self.0.set(turns);
        if turns > Self::MOST {
            return Err(Fault::Endless(Self::MOST));
        }
        Ok(())
    }
}

/// What becomes of a value from one turn to the next.
enum After {
    /// It stays as it is.
    Same,
    /// It is what lies in this place.
    Moved(Slot),
    /// It is this.
    Made(Value),
}

impl Sight<'_> {
    /// What `turns` come to for `row`.
    pub(super) fn iterated(&self, turns: &Turns, row: &Row) -> Result<Value, Fault> {
        let mut row = row.clone();
        let mut lease = self.facts().lease();
        let mut weights = Vec::with_capacity(turns.first.len());
        for (slot, first) in turns.slots.iter().zip(&turns.first) {
            let value = self.eval(first, &row)?;
            weights.push(value.weight());
            row.put(*slot, value);
        }
        let others = turns.slots.get(turns.first.len()..).unwrap_or_default();
        while self.holds(&turns.goes_on, &row)? == Some(true) {
            self.toil.turn()?;
            for (slot, step) in others.iter().zip(&turns.steps) {
                let value = self.eval(step, &row)?;
                row.put(*slot, value);
            }
            self.turned(turns, &mut row, &mut weights)?;
            lease.hold(weights.iter().copied().fold(0, usize::saturating_add))?;
            // What is made of something that is not known may go on for good.
            if self.is_short() {
                return Ok(Value::Null);
            }
        }
        self.eval(&turns.made, &row)
    }

    /// Has the values in `row` that go from one of `turns` to the next, of these `weights`, be what
    /// they are after this one.
    fn turned(&self, turns: &Turns, row: &mut Row, weights: &mut [usize]) -> Result<(), Fault> {
        let mut after = Vec::with_capacity(turns.next.len());
        for (slot, next) in turns.slots.iter().zip(&turns.next) {
            let next = self.chosen(next, row)?;
            after.push(match next {
                Expr::Bound(from) if from == slot => After::Same,
                Expr::Bound(from) => After::Moved(*from),
                other => After::Made(self.eval(other, row)?),
            });
        }
        let after = taken(&turns.slots, after, row);
        let places = turns.slots.iter().zip(weights).zip(after);
        for ((slot, weight), held) in places {
            if let Some(held) = held {
                *weight = held.weight();
                row.put(*slot, held);
            }
        }
        Ok(())
    }

    /// The part of `expr` that it is for `row`, where it is one of several.
    fn chosen<'e>(&self, mut expr: &'e Expr, row: &Row) -> Result<&'e Expr, Fault> {
        while let Expr::Case(cases, otherwise) = expr {
            expr = otherwise;
            for (condition, result) in cases {
                if self.holds(condition, row)? == Some(true) {
                    expr = result;
                    break;
                }
            }
        }
        Ok(expr)
    }
}

/// What each of `slots` is to hold `after` a turn, if it is something else than before. What `row`
/// has in a place of the turn, and nothing else wants, is taken from there.
fn taken(slots: &[Slot], after: Vec<After>, row: &mut Row) -> Vec<Option<Held>> {
    let mut wanted: Vec<Slot> = Vec::new();
    for (slot, after) in slots.iter().zip(&after) {
        match after {
            After::Same => wanted.push(*slot),
            After::Moved(from) => wanted.push(*from),
            After::Made(_) => {}
        }
    }
    let mut take = |from: Slot| {
        let times = wanted.iter().filter(|slot| **slot == from).count();
        if times > 1 || !slots.contains(&from) {
            return row.held(from).clone();
        }
        row.take(from)
    };
    let after = after.into_iter();
    let after = after.map(|after| match after {
        After::Same => None,
        After::Moved(from) => Some(take(from)),
        After::Made(value) => Some(value.into()),
    });
    after.collect()
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::{BinaryOp, CmpOp};

    use super::Toil;
    use crate::plan::Slot;
    use crate::plan::expr::{Expr, Function, Turns};
    use crate::row::{Held, Row};
    use crate::run::eval::Sight;
    use crate::run::facts::Facts;
    use crate::run::fault::Fault;

    /// What two values come to that take each other's place while `n`, the third, is less than
    /// `most`, where each turn has it be one more.
    fn swapped(most: i64) -> Result<Value, Fault> {
        let [a, b, n, more] = {
            let b = Slot::FIRST.next();
            [Slot::FIRST, b, b.next(), b.next().next()]
        };
        let number = |number| Expr::Constant(Value::Int64(number));
        let turns = Turns {
            slots: vec![a, b, n, more],
            first: vec![number(10), number(20), number(0)],
            goes_on: Expr::Apply(
                Function::Compare(CmpOp::Lt),
                vec![Expr::Bound(n), number(most)],
            ),
            steps: vec![Expr::Apply(
                Function::Binary(BinaryOp::Add),
                vec![Expr::Bound(n), number(1)],
            )],
            next: vec![Expr::Bound(b), Expr::Bound(a), Expr::Bound(more)],
            made: Expr::Apply(Function::List, [a, b, n].map(Expr::Bound).into()),
        };
        Sight::new(&Facts::default()).eval(&Expr::Iterated(Box::new(turns)), &Row::default())
    }

    #[test]
    fn what_a_turn_leaves_is_by_what_all_were_in_it() {
        for (most, left) in [(0, [10, 20, 0]), (1, [20, 10, 1]), (4, [10, 20, 4])] {
            let left = left.map(Value::Int64).into();
            assert_eq!(swapped(most), Ok(Value::List(left)));
        }
    }

    #[test]
    fn what_two_places_want_is_left_to_both() {
        let [a, b, c] = [Slot::FIRST, Slot::FIRST.next(), Slot::FIRST.next().next()];
        let text = |text: &str| Held::from(Value::Text(text.to_owned()));
        let mut row = Row::of([(a, text("a")), (b, text("b")), (c, text("c"))]);
        let after = vec![super::After::Moved(c), super::After::Moved(c)];
        let held = super::taken(&[a, b, c], after, &mut row);
        assert_eq!(held, [Some(text("c")), Some(text("c"))]);
        let after = vec![super::After::Same, super::After::Moved(a)];
        let held = super::taken(&[a, b, c], after, &mut row);
        assert_eq!(held, [None, Some(text("a"))]);
        assert_eq!(*row.held(a), text("a"));
        // What is not of the turn is there for the next one.
        let held = super::taken(&[a], vec![super::After::Moved(b)], &mut row);
        assert_eq!(held, [Some(text("b"))]);
        assert_eq!(*row.held(b), text("b"));
    }

    #[test]
    fn turns_come_to_an_end() {
        let toil = Toil::default();
        for _ in 0..Toil::MOST {
            assert_eq!(toil.turn(), Ok(()));
        }
        assert_eq!(toil.turn(), Err(Fault::Endless(Toil::MOST)));
    }
}
