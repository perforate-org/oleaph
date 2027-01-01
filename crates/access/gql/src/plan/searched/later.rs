//! What the later parts of a search read of the vertex that ended an earlier one.

use leaph_gql::ast::CmpOp;

use crate::plan::Slot;
use crate::plan::expr::{Expr, Function};

/// Which of two values it is better to have, of what a later part reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Better {
    /// Neither: they go on in ways of their own.
    Neither,
    /// The less: wherever the more goes on, it does.
    Less,
    /// The more.
    More,
}

/// What is read of a vertex.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Later {
    /// No more than these, which are each of it alone.
    Some(Vec<(Expr, Better)>),
    /// Which one it is.
    All,
}

impl Later {
    /// No more than that it is one.
    pub(crate) const NOTHING: Self = Self::Some(Vec::new());

    /// What `conditions`, all of which are to be true, read of the vertex at `slot`.
    pub(super) fn of<'c>(slot: Slot, conditions: impl IntoIterator<Item = &'c Expr>) -> Self {
        let mut later = Self::NOTHING;
        for condition in conditions {
            later.wanting(slot, condition);
        }
        later
    }

    /// Adds what `condition` reads, which is to be true.
    fn wanting(&mut self, slot: Slot, condition: &Expr) {
        if let Expr::And(both) = condition {
            for one in both.iter() {
                self.wanting(slot, one);
            }
            return;
        }
        let sides = compared(condition);
        let Some(sides) = sides else {
            self.reading(slot, condition);
            return;
        };
        for (side, better) in sides {
            if is_of(slot, side) {
                self.add(side, better);
            } else {
                self.reading(slot, side);
            }
        }
    }

    /// Adds what `expr` reads, whatever it makes of it.
    fn reading(&mut self, slot: Slot, expr: &Expr) {
        if *expr == Expr::Bound(slot) {
            *self = Self::All;
        } else if is_of(slot, expr) {
            self.add(expr, Better::Neither);
        } else {
            for child in expr.clone().children() {
                self.reading(slot, child);
            }
        }
    }

    fn add(&mut self, expr: &Expr, better: Better) {
        let Self::Some(read) = self else {
            return;
        };
        match read.iter_mut().find(|(one, _)| one == expr) {
            None => read.push((expr.clone(), better)),
            Some((_, known)) if *known == better => {}
            Some((_, known)) => *known = Better::Neither,
        }
    }
}

/// The sides of `condition` if it says that one is less than the other, each with
/// which values are better there.
const fn compared(condition: &Expr) -> Option<[(&Expr, Better); 2]> {
    let Expr::Apply(function, sides) = condition else {
        return None;
    };
    let (Function::Compare(op) | Function::Meets(op)) = function.in_gql() else {
        return None;
    };
    let [left, right] = sides.as_slice() else {
        return None;
    };
    match op {
        CmpOp::Lt | CmpOp::Le => Some([(left, Better::Less), (right, Better::More)]),
        CmpOp::Gt | CmpOp::Ge => Some([(left, Better::More), (right, Better::Less)]),
        CmpOp::Eq | CmpOp::Ne => None,
    }
}

/// Whether `expr` is something that the vertex at `slot` has.
fn is_of(slot: Slot, expr: &Expr) -> bool {
    matches!(expr, Expr::Property(of, _) | Expr::Labeled(of, _) if **of == Expr::Bound(slot))
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::CmpOp;

    use super::{Better, Later};
    use crate::plan::Slot;
    use crate::plan::expr::{Expr, Function, Labels, Property};

    const HERE: Slot = Slot::FIRST;
    const THERE: Slot = Slot::FIRST.next();

    fn has(slot: Slot, name: &str) -> Expr {
        let property = Property {
            name: name.into(),
            number: None,
        };
        Expr::Property(Box::new(Expr::Bound(slot)), property)
    }

    fn compare(one: Expr, op: CmpOp, other: Expr) -> Expr {
        Expr::Apply(Function::Compare(op), vec![one, other])
    }

    #[test]
    fn the_side_of_a_comparison_says_which_values_are_better() {
        let less = [CmpOp::Lt, CmpOp::Le].map(|op| (op, [Better::Less, Better::More]));
        let more = [CmpOp::Gt, CmpOp::Ge].map(|op| (op, [Better::More, Better::Less]));
        let equal = [CmpOp::Eq, CmpOp::Ne].map(|op| (op, [Better::Neither; 2]));
        for (op, [left, right]) in less.into_iter().chain(more).chain(equal) {
            let [age, its] = [HERE, THERE].map(|slot| has(slot, "age"));
            let one = compare(age.clone(), op, its.clone());
            assert_eq!(
                Later::of(HERE, [&one]),
                Later::Some(vec![(age.clone(), left)])
            );
            let other = compare(its, op, age.clone());
            assert_eq!(Later::of(HERE, [&other]), Later::Some(vec![(age, right)]));
        }
    }

    #[test]
    fn neither_value_is_better_where_more_than_that_is_read() {
        let [age, its] = [HERE, THERE].map(|slot| has(slot, "age"));
        let less = compare(age.clone(), CmpOp::Lt, its.clone());
        let neither = Later::Some(vec![(age.clone(), Better::Neither)]);
        let more = compare(age.clone(), CmpOp::Gt, its);
        assert_eq!(Later::of(HERE, [&less, &more]), neither);
        // It is not known that the comparison is to be true.
        let maybe = Expr::Apply(Function::Not, vec![less.clone()]);
        assert_eq!(Later::of(HERE, [&maybe]), neither);
        let both = Expr::And(Box::new([less.clone(), less.clone()]));
        let better = Later::Some(vec![(age, Better::Less)]);
        assert_eq!(Later::of(HERE, [&both, &less]), better);
    }

    #[test]
    fn a_vertex_is_itself_where_it_is_read_as_such() {
        let same = compare(Expr::Bound(HERE), CmpOp::Eq, Expr::Bound(THERE));
        let older = compare(has(HERE, "age"), CmpOp::Gt, Expr::Constant(Value::Int64(1)));
        assert_eq!(Later::of(HERE, [&older, &same, &older]), Later::All);
        assert_eq!(Later::of(THERE.next(), [&older, &same]), Later::NOTHING);
        let labeled = Expr::Labeled(Box::new(Expr::Bound(HERE)), Labels::Any);
        let read = Later::Some(vec![(labeled.clone(), Better::Neither)]);
        assert_eq!(Later::of(HERE, [&labeled]), read);
    }
}
