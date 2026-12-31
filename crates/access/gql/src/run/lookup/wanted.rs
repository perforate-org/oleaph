//! The values that a look into an index is for.

use std::slice;

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;

use super::gathered::Every;
use crate::catalog::index::contents::{Test, wanted};
use crate::catalog::index::entry::{Shelf, Sought, Stretch};
use crate::plan::expr::Expr;
use crate::plan::looking::{Alike, Way};
use crate::run::eval::function;
use crate::run::fault::Fault;

/// The most stretches that several values under one property and several under the
/// next are looked for in. With more, what is under the first alone is read.
const MOST: usize = 1 << 12;

/// What one row wants in one way.
#[derive(Debug)]
pub(super) struct Wanted {
    /// The values of which one is to be under each of the first properties.
    alike: Vec<Vec<Value>>,
    /// How the value under the next one is to compare, and with what.
    by: Vec<Sought>,
    /// What is to be in the values of an index of contents: in which, how, and what.
    holding: Vec<(u8, Test, Value)>,
}

impl Wanted {
    /// What `way` says, where `eval` tells what its expressions are.
    pub(super) fn of(
        way: &Way,
        eval: impl Fn(&Expr) -> Result<Value, Fault>,
    ) -> Result<Self, Fault> {
        let alike = way.alike.iter().map(|of| {
            let mut told = values(of, &eval)?;
            function::known(&told)?;
            // Nothing is equal to a NULL.
            told.retain(|value| *value != Value::Null);
            Ok::<_, Fault>(told)
        });
        let holding = way.holding.iter().map(|holding| {
            let with = eval(&holding.with)?;
            function::known(slice::from_ref(&with))?;
            Ok::<_, Fault>((holding.part, holding.test, with))
        });
        Ok(Self {
            alike: alike.collect::<Result<_, _>>()?,
            holding: holding.collect::<Result<_, _>>()?,
            by: sought(&way.by, eval)?,
        })
    }

    /// Where among `all` of an index, or of a vertex, it lies, in each of these: none lies
    /// elsewhere. `None` when an index is no help.
    pub(super) fn within(self, all: &Shelf) -> Option<Every> {
        if self.holding.is_empty() {
            return Some(vec![self.valued(all)?]);
        }
        let each = self.holding.iter();
        let each = each.filter_map(|(part, test, with)| wanted(*part, *test, with));
        let each = each.flatten().map(|terms| {
            let stretches = terms.iter().map(|term| all.of_term(term));
            Some(Stretch::apart(stretches.collect::<Option<_>>()?))
        });
        let mut every = each.collect::<Option<Every>>()?;
        every.sort_unstable();
        every.dedup();
        (!every.is_empty()).then_some(every)
    }

    /// Where it lies by the values themselves.
    fn valued(self, all: &Shelf) -> Option<Vec<Stretch>> {
        if has_null(&self.by) {
            return Some(Vec::new());
        }
        let is_alone = self.alike.is_empty();
        let mut shelves = vec![all.clone()];
        let mut by = self.by.as_slice();
        for (at, values) in self.alike.iter().enumerate() {
            if at > 0 && shelves.len().saturating_mul(values.len()) > MOST {
                by = &[];
                break;
            }
            let each = shelves.iter().flat_map(|begun| {
                let values = values.iter().map(slice::from_ref);
                values.map(|value| begun.clone().alike(value))
            });
            shelves = each.collect::<Option<_>>()?;
        }
        let each = shelves.iter().map(|begun| {
            let whole = || begun.all().filter(|_| !is_alone);
            begun.both(by).or_else(whole)
        });
        each.collect()
    }
}

/// What `by` looks for, where `eval` tells what its expressions are.
pub(super) fn sought(
    by: &[(CmpOp, Expr)],
    eval: impl Fn(&Expr) -> Result<Value, Fault>,
) -> Result<Vec<Sought>, Fault> {
    let each = by.iter().map(|(op, value)| {
        let with = eval(value)?;
        function::known(slice::from_ref(&with))?;
        Ok(Sought::Compared(*op, with))
    });
    each.collect()
}

/// Whether one of `sought` compares with a NULL, as nothing does.
pub(super) fn has_null(sought: &[Sought]) -> bool {
    let is_null = |one: &Sought| matches!(one, Sought::Compared(_, Value::Null));
    sought.iter().any(is_null)
}

/// Those that `alike` says, where `eval` tells what its expressions are.
pub(in crate::run) fn values(
    alike: &Alike,
    eval: impl Fn(&Expr) -> Result<Value, Fault>,
) -> Result<Vec<Value>, Fault> {
    match alike {
        Alike::This(one) => Ok(vec![eval(one)?]),
        Alike::Any(all) => all.iter().map(eval).collect(),
        Alike::In(list) => entries(eval(list)?),
    }
}

/// The entries of `list`, none if there is no list.
fn entries(list: Value) -> Result<Vec<Value>, Fault> {
    if let Value::List(entries) = list {
        Ok(entries)
    } else if list == Value::Null {
        Ok(Vec::new())
    } else {
        Err(Fault::NotAList)
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::CmpOp;

    use super::{MOST, Wanted};
    use crate::catalog::index::Sharing;
    use crate::catalog::index::entry::{Sought, Stretch};
    use crate::plan::access::tests::look;

    /// The numbers up to `many`, all apart from each other.
    fn numbers(many: usize) -> Vec<Value> {
        let numbers = (0_i64..).step_by(2).take(many);
        numbers.map(Value::Int64).collect()
    }

    #[test]
    fn many_values_of_two_are_looked_for_by_the_first_alone() {
        let shelf = look(&[1, 2, 3], Sharing::Many, &[]).index.shelf(None);
        let within = |alike: &[usize]| {
            let wanted = Wanted {
                alike: alike.iter().copied().map(numbers).collect(),
                by: vec![Sought::Compared(CmpOp::Lt, Value::Int64(5))],
                holding: Vec::new(),
            };
            wanted.valued(&shelf).unwrap()
        };
        assert_eq!(within(&[MOST + 1]).len(), MOST + 1, "one may be of any");
        let most = within(&[2, MOST >> 1]);
        assert_eq!(most.len(), MOST);
        let first = within(&[2, (MOST >> 1) + 1]);
        assert_eq!(first.len(), 2);
        // These have all of the others.
        let all = Stretch::apart([most, first.clone()].concat());
        assert_eq!(all, first);
        assert!(within(&[2, 0]).is_empty());
    }

    #[test]
    fn nothing_is_read_for_what_is_compared_with_a_null() {
        let shelf = look(&[1, 2], Sharing::Many, &[]).index.shelf(None);
        let wanted = Wanted {
            alike: vec![numbers(3)],
            by: vec![Sought::Compared(CmpOp::Lt, Value::Null)],
            holding: Vec::new(),
        };
        assert_eq!(wanted.valued(&shelf), Some(Vec::new()));
    }
}
