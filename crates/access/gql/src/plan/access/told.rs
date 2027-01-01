//! What conditions say of what there is: how it compares with something, or what it
//! is one of.

use leaph_gql::ast::{CmpOp, ListQuantifier};
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::PostgresFunction;

use crate::catalog::index::contents::Test;
use crate::plan::expr::{Expr, Function};
use crate::plan::looking::Alike;

/// What some facts say of things.
#[derive(Debug, Default)]
pub(super) struct Told {
    /// How each compares with another.
    pub compared: Vec<(Expr, CmpOp, Expr)>,
    /// What each is one of.
    pub among: Vec<(Expr, Alike)>,
    /// What each has in it.
    pub holding: Vec<(Expr, Test, Expr)>,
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
            let holding = holding(fact).into_iter();
            let holding = holding.filter(|(_, _, with)| is_known(with));
            let holding = holding.map(|(of, test, with)| (of.clone(), test, with.clone()));
            told.holding.extend(holding);
        }
        told
    }
}

/// The two sides of `fact`, if it compares something, either first.
pub(super) fn sides(fact: &Expr) -> Vec<(&Expr, CmpOp, &Expr)> {
    if let Expr::Apply(function, sides) = fact
        && let Function::Compare(op) = function.in_gql()
        && let [one, other] = sides.as_slice()
    {
        vec![(one, op, other), (other, flipped(op), one)]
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
pub(super) fn among(fact: &Expr) -> Option<(&Expr, Alike)> {
    if let Expr::Apply(function, all) = fact
        && function.in_gql() == Function::In
    {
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

/// What `fact` says to be in others, and in which.
fn holding(fact: &Expr) -> Vec<(&Expr, Test, &Expr)> {
    if let Expr::Each(ListQuantifier::Any, ..) = fact {
        // `with = ANY (of)`.
        let list = among(fact).and_then(|(with, list)| match list {
            Alike::In(_) => Some(with),
            Alike::This(_) | Alike::Any(_) => None,
        });
        let Expr::Each(_, _, parts) = fact else {
            return Vec::new();
        };
        let [of, _] = &**parts;
        return list
            .map(|with| (of, Test::Entry, with))
            .into_iter()
            .collect();
    }
    let Expr::Apply(function, sides) = fact else {
        return Vec::new();
    };
    let [one, other] = sides.as_slice() else {
        return Vec::new();
    };
    let json = |is: JsonFunction| *function == Function::Json(is);
    let postgres = |is: PostgresFunction| *function == Function::Postgres(is);
    if postgres(PostgresFunction::Overlap) {
        return vec![(one, Test::Some, other), (other, Test::Some, one)];
    }
    let told = [
        (json(JsonFunction::Contains), (one, Test::Document, other)),
        (json(JsonFunction::Contained), (other, Test::Document, one)),
        (json(JsonFunction::Exists), (one, Test::Key, other)),
        (json(JsonFunction::ExistsAny), (one, Test::SomeKey, other)),
        (json(JsonFunction::ExistsAll), (one, Test::EachKey, other)),
        (
            postgres(PostgresFunction::Contains),
            (one, Test::Each, other),
        ),
        (
            postgres(PostgresFunction::Contained),
            (other, Test::Each, one),
        ),
        (
            postgres(PostgresFunction::VectorQueried),
            (one, Test::Words, other),
        ),
    ];
    let told = told.into_iter().filter_map(|(is, told)| is.then_some(told));
    told.collect()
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
