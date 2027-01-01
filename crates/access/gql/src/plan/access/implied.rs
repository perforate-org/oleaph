//! What is true where something else is.
//!
//! An index may have entries only of what a condition is true of. It finds all that
//! a query wants if that is true wherever what the query asks is. This says so of
//! conditions that are alike, or that say of one thing how it compares with
//! constants, as `PostgreSQL` does (`predtest.c`). It may say no where it is so.

use std::cmp::Ordering;

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use leaph_gql_eval::scalar::compare_property_values;

use crate::plan::expr::{Expr, Function};

/// Whether `wanted` is true wherever each of `facts` is.
pub(crate) fn is_implied(facts: &[Expr], wanted: &Expr) -> bool {
    if facts.contains(wanted) || facts.iter().any(|fact| implies(fact, wanted)) {
        return true;
    }
    if let Expr::And(both) = wanted {
        both.iter().all(|one| is_implied(facts, one))
    } else if let Expr::Or(either) = wanted {
        either.iter().any(|one| is_implied(facts, one))
    } else {
        *wanted == Expr::Constant(Value::Bool(true))
    }
}

/// Whether `wanted` is true wherever `fact` alone is, by what the fact is.
fn implies(fact: &Expr, wanted: &Expr) -> bool {
    if let Expr::And(both) = fact {
        is_implied(both.as_slice(), wanted)
    } else if let Expr::Or(either) = fact {
        let mut either = either.iter();
        either.all(|one| is_implied(std::slice::from_ref(one), wanted))
    } else {
        told(fact).is_some_and(|told| told.implies(wanted))
    }
}

/// How something compares with one of some constants.
struct Told<'e> {
    of: &'e Expr,
    op: CmpOp,
    /// It does with one of these, whichever it is.
    with: Vec<&'e Value>,
}

/// What `expr` says of how something compares with constants, if it does. Where it
/// is true, neither is NULL.
fn told(expr: &Expr) -> Option<Told<'_>> {
    const TRUE: &Value = &Value::Bool(true);
    const FALSE: &Value = &Value::Bool(false);
    let equal = |of, value| Told {
        of,
        op: CmpOp::Eq,
        with: vec![value],
    };
    let Expr::Apply(function, args) = expr else {
        // It says so itself.
        return Some(equal(expr, TRUE));
    };
    match (function.in_gql(), args.as_slice()) {
        (Function::Not, [of]) => Some(equal(of, FALSE)),
        (Function::Compare(op), [of, Expr::Constant(value)]) => Some(Told {
            of,
            op,
            with: vec![value],
        }),
        (Function::Compare(op), [Expr::Constant(value), of]) => Some(Told {
            of,
            op: turned(op),
            with: vec![value],
        }),
        (Function::In, [of, list @ ..]) => {
            let with = list.iter().map(|one| {
                if let Expr::Constant(value) = one {
                    Some(value)
                } else {
                    None
                }
            });
            let with = with.collect::<Option<Vec<_>>>()?;
            Some(Told {
                of,
                op: CmpOp::Eq,
                with,
            })
        }
        _ => None,
    }
}

impl Told<'_> {
    /// Whether `wanted` is true wherever this is.
    fn implies(&self, wanted: &Expr) -> bool {
        // One that nothing is equal to is never true, and says nothing here.
        if self.with.is_empty() || self.with.contains(&&Value::Null) {
            return false;
        }
        if let Some(of) = is_there(wanted) {
            return of == self.of;
        }
        let Some(wanted) = told(wanted).filter(|wanted| wanted.of == self.of) else {
            return false;
        };
        self.with.iter().all(|value| {
            let mut any = wanted.with.iter();
            any.any(|other| follows((self.op, value), (wanted.op, other)))
        })
    }
}

/// What `expr` says is not NULL, if that is what it says.
fn is_there(expr: &Expr) -> Option<&Expr> {
    if let Expr::Apply(Function::Not, of) = expr
        && let [Expr::Apply(Function::IsNull, of)] = of.as_slice()
        && let [of] = of.as_slice()
    {
        Some(of)
    } else {
        None
    }
}

/// Whether whatever compares as `told` with the value beside that does as `wanted`
/// with the other.
fn follows((told, value): (CmpOp, &Value), (wanted, other): (CmpOp, &Value)) -> bool {
    use CmpOp::{Eq, Ge, Gt, Le, Lt, Ne};
    let Some(order) = compare_property_values(value, other) else {
        return false;
    };
    match (told, wanted) {
        (Eq, _) => holds(order, wanted),
        (Ne, Ne) => order == Ordering::Equal,
        (Gt | Ge, Gt | Ge) | (Lt | Le, Lt | Le) if order == Ordering::Equal => {
            // Only what may be the value itself is not beyond it.
            told == wanted || matches!(told, Gt | Lt)
        }
        (Gt | Ge, Gt | Ge | Ne) => {
            order == Ordering::Greater || (told, order) == (Gt, Ordering::Equal)
        }
        (Lt | Le, Lt | Le | Ne) => {
            order == Ordering::Less || (told, order) == (Lt, Ordering::Equal)
        }
        (Ne, Eq | Lt | Le | Gt | Ge) | (Gt | Ge, Eq | Lt | Le) | (Lt | Le, Eq | Gt | Ge) => false,
    }
}

/// Whether what is in this `order` to another compares with it as `op` says.
const fn holds(order: Ordering, op: CmpOp) -> bool {
    match op {
        CmpOp::Eq => order.is_eq(),
        CmpOp::Ne => order.is_ne(),
        CmpOp::Lt => order.is_lt(),
        CmpOp::Le => order.is_le(),
        CmpOp::Gt => order.is_gt(),
        CmpOp::Ge => order.is_ge(),
    }
}

/// `op` with its sides the other way round.
const fn turned(op: CmpOp) -> CmpOp {
    match op {
        CmpOp::Eq => CmpOp::Eq,
        CmpOp::Ne => CmpOp::Ne,
        CmpOp::Lt => CmpOp::Gt,
        CmpOp::Gt => CmpOp::Lt,
        CmpOp::Le => CmpOp::Ge,
        CmpOp::Ge => CmpOp::Le,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Slot;

    const OPS: [CmpOp; 6] = [
        CmpOp::Eq,
        CmpOp::Ne,
        CmpOp::Lt,
        CmpOp::Le,
        CmpOp::Gt,
        CmpOp::Ge,
    ];

    fn apply(function: Function, args: &[Expr]) -> Expr {
        Expr::Apply(function, args.to_vec())
    }

    fn column() -> Expr {
        Expr::Bound(Slot::FIRST)
    }

    fn number(value: i64) -> Expr {
        Expr::Constant(Value::Int64(value))
    }

    fn compares(op: CmpOp, value: i64) -> Expr {
        apply(Function::Compare(op), &[column(), number(value)])
    }

    #[test]
    fn a_comparison_implies_just_those_that_are_true_of_all_it_is_true_of() {
        let pairs = OPS.iter().flat_map(|op| [1, 3].map(|value| (*op, value)));
        let pairs: Vec<_> = pairs.collect();
        for (op, value) in pairs.clone() {
            let fact = [compares(op, value)];
            let turned = [apply(
                Function::Compare(turned(op)),
                &[number(value), column()],
            )];
            for (other, of) in pairs.clone() {
                let mut all = (0_i64..5).filter(|x| holds(x.cmp(&value), op));
                let is_so = all.all(|x| holds(x.cmp(&of), other));
                let wanted = compares(other, of);
                let why = format!("{op:?} {value} and {other:?} {of}");
                assert_eq!(is_implied(&fact, &wanted), is_so, "{why}");
                assert_eq!(is_implied(&turned, &wanted), is_so, "{why}, turned");
            }
        }
    }

    #[test]
    fn whatever_is_compared_is_there() {
        let null = apply(Function::IsNull, &[column()]);
        let there = apply(Function::Not, std::slice::from_ref(&null));
        let one = compares(CmpOp::Lt, 1);
        assert!(is_implied(std::slice::from_ref(&one), &there));
        assert!(!is_implied(std::slice::from_ref(&one), &null));
        assert!(!is_implied(std::slice::from_ref(&there), &one));
        let other = apply(Function::Not, &[apply(Function::IsNull, &[number(1)])]);
        assert!(!is_implied(&[one], &other));
        // What is never true is of no use, and NULL is not compared.
        let none = apply(
            Function::Compare(CmpOp::Eq),
            &[column(), Expr::Constant(Value::Null)],
        );
        assert!(!is_implied(&[none], &there));
    }

    #[test]
    fn a_column_says_that_it_is_true() {
        let of = |value| {
            let value = Expr::Constant(Value::Bool(value));
            apply(Function::Compare(CmpOp::Eq), &[column(), value])
        };
        let not = apply(Function::Not, &[column()]);
        assert!(is_implied(&[column()], &of(true)));
        assert!(is_implied(&[of(true)], &column()));
        assert!(is_implied(std::slice::from_ref(&not), &of(false)));
        assert!(is_implied(&[of(false)], &not));
        assert!(!is_implied(&[column()], &not));
        assert!(!is_implied(&[of(false)], &column()));
    }

    #[test]
    fn a_list_and_both_and_either_imply_what_each_does() {
        let list = |values: &[i64]| {
            let values = values.iter().copied().map(number);
            let of: Vec<_> = std::iter::once(column()).chain(values).collect();
            apply(Function::In, &of)
        };
        assert!(is_implied(&[list(&[1, 2])], &list(&[3, 2, 1])));
        assert!(!is_implied(&[list(&[1, 4])], &list(&[3, 2, 1])));
        assert!(is_implied(&[list(&[1, 2])], &compares(CmpOp::Lt, 3)));
        let (low, high) = (compares(CmpOp::Lt, 1), compares(CmpOp::Gt, 5));
        let both = Expr::And(Box::new([low.clone(), high.clone()]));
        let either = Expr::Or(Box::new([low.clone(), high.clone()]));
        assert!(is_implied(std::slice::from_ref(&both), &low));
        assert!(is_implied(&[low.clone(), high.clone()], &both));
        assert!(!is_implied(std::slice::from_ref(&low), &both));
        assert!(is_implied(std::slice::from_ref(&high), &either));
        assert!(!is_implied(std::slice::from_ref(&either), &high));
        let apart = compares(CmpOp::Ne, 3);
        assert!(is_implied(&[either], &apart));
        assert!(is_implied(&[], &Expr::Constant(Value::Bool(true))));
        assert!(!is_implied(&[], &Expr::Constant(Value::Bool(false))));
    }
}
