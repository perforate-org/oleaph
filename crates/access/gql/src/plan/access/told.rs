//! What conditions say of what there is: how it compares with something, or what it
//! is one of.

use leaph_gql::ast::{CmpOp, ListQuantifier};

use crate::plan::expr::{Expr, Function};
use crate::plan::looking::Alike;

/// What some facts say of things.
#[derive(Debug, Default)]
pub(super) struct Told {
    /// How each compares with another.
    pub compared: Vec<(Expr, CmpOp, Expr)>,
    /// What each is one of.
    pub among: Vec<(Expr, Alike)>,
}

impl Told {
    /// What `facts` say by what `is_known`.
    pub(super) fn by(facts: &[&Expr], is_known: impl Fn(&Expr) -> bool) -> Self {
        let mut told = Self::default();
        for fact in facts {
            let compared = sides(fact).into_iter();
            let compared = compared.filter(|(_, _, with)| is_known(with));
            let compared = compared.map(|(of, op, with)| (of.clone(), op, with.clone()));
            told.compared.extend(compared);
            if let Some((of, mut any)) = among(fact)
                && any.exprs().into_iter().all(|one| is_known(one))
            {
                told.among.push((of.clone(), any));
            }
        }
        told
    }
}

/// The two sides of `fact`, if it compares something, either first.
pub(super) fn sides(fact: &Expr) -> Vec<(&Expr, CmpOp, &Expr)> {
    if let Expr::Apply(Function::Compare(op), sides) = fact
        && let [one, other] = sides.as_slice()
    {
        vec![(one, *op, other), (other, flipped(*op), one)]
    } else {
        Vec::new()
    }
}

/// `op` with its sides the other way round.
const fn flipped(op: CmpOp) -> CmpOp {
    match op {
        CmpOp::Eq => CmpOp::Eq,
        CmpOp::Ne => CmpOp::Ne,
        CmpOp::Lt => CmpOp::Gt,
        CmpOp::Gt => CmpOp::Lt,
        CmpOp::Le => CmpOp::Ge,
        CmpOp::Ge => CmpOp::Le,
    }
}

/// What `fact` says to be one of others, and of which.
fn among(fact: &Expr) -> Option<(&Expr, Alike)> {
    if let Expr::Apply(Function::In, all) = fact {
        let (of, others) = all.split_first()?;
        return Some((of, Alike::of(others.to_vec())));
    }
    let Expr::Each(ListQuantifier::Any, entry, parts) = fact else {
        return None;
    };
    let [list, is_so] = &**parts;
    let is_entry = |expr: &Expr| *expr == Expr::Bound(*entry);
    let mut same = sides(is_so).into_iter();
    let (of, ..) = same.find(|(_, op, with)| *op == CmpOp::Eq && is_entry(with))?;
    Some((of, Alike::In(list.clone())))
}

/// The conditions of which `fact` says that one is true, if it is not one alone.
pub(super) fn either(fact: &Expr) -> Option<Vec<&Expr>> {
    let mut each = Vec::new();
    let mut ahead = vec![fact];
    while let Some(one) = ahead.pop() {
        if let Expr::Or(both) = one {
            ahead.extend(both.iter().rev());
        } else {
            each.push(one);
        }
    }
    (each.len() > 1).then_some(each)
}
