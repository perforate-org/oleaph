//! What a `WHERE` asks of a row, as the conditions that permits have.
//!
//! A permit asks several things of what it is of, all of which are to be so;
//! and of several permits one is enough. So what is asked is turned into cases,
//! of which one is to be so. `NOT` goes down to what is compared: a row is let
//! through where the whole is true, not where it is unknown.

use std::collections::BTreeMap;

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, TruthValue};

use super::super::granting::refused;
use super::super::indexing::named;
use crate::catalog::Catalog;
use crate::catalog::name::Name;
use crate::catalog::permit::condition::{Comparison, Proviso, Test};
use crate::plan::lower::{self, Refused};
use crate::run::eval::constant;

/// How many cases there may be, each of which is a rule to look at for a row.
const MOST: usize = 16;

/// All of which is to be so.
type Case = Vec<Test>;

/// Whether something is to be true or false.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sought {
    True,
    False,
}

impl Sought {
    const fn opposite(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
        }
    }

    /// The comparison that is true where `comparison` is this.
    const fn of(self, comparison: Comparison) -> Comparison {
        match self {
            Self::True => comparison,
            Self::False => comparison.opposite(),
        }
    }

    const fn value(self) -> Value {
        Value::Bool(matches!(self, Self::True))
    }
}

/// What is compared with a column.
enum Beside {
    /// Whoever asks.
    Asker,
    /// The same each time.
    Value(Value),
}

/// The conditions of which one is to be so for `asked` to be true of a row.
pub(super) fn cases(asked: &Expr) -> Result<Vec<Proviso>, Refused> {
    let cases = sought(asked, Sought::True)?;
    let provisos = cases.into_iter().map(|case| Proviso::new(case, None));
    provisos.collect::<Result<_, _>>().map_err(refused)
}

fn unsupported() -> Refused {
    Refused::Unsupported(
        "a permit WHERE anything but columns, each compared with a constant or CURRENT_USER, \
         (GQL's GRANT takes EXISTS)"
            .to_owned(),
    )
}

/// The cases in which `asked` is what is `sought`.
fn sought(asked: &Expr, is: Sought) -> Result<Vec<Case>, Refused> {
    match (&asked.kind, is) {
        (ExprKind::Not(inner), _) => sought(inner, is.opposite()),
        (ExprKind::And(left, right), Sought::True) | (ExprKind::Or(left, right), Sought::False) => {
            both(&sought(left, is)?, &sought(right, is)?)
        }
        (ExprKind::Or(left, right), Sought::True) | (ExprKind::And(left, right), Sought::False) => {
            let mut either = sought(left, is)?;
            either.extend(sought(right, is)?);
            few(either)
        }
        (
            ExprKind::IsTruth {
                expr,
                value,
                negated: false,
            },
            Sought::True,
        ) => match value {
            TruthValue::True => sought(expr, Sought::True),
            TruthValue::False => sought(expr, Sought::False),
            TruthValue::Unknown => Err(unsupported()),
        },
        (ExprKind::Compare { left, op, right }, _) => {
            let comparison = Comparison::from(*op);
            let (column, comparison, other) = match (column(left)?, column(right)?) {
                (Some(column), None) => (column, comparison, right),
                (None, Some(column)) => (column, comparison.turned(), left),
                (Some(_), Some(_)) | (None, None) => return Err(unsupported()),
            };
            let test = test(column, is.of(comparison), beside(other)?)?;
            Ok(vec![vec![test]])
        }
        (
            ExprKind::InList {
                expr,
                list,
                negated,
            },
            _,
        ) => {
            let column = column(expr)?.ok_or_else(unsupported)?;
            let is = if *negated { is.opposite() } else { is };
            listed(&column, list, is)
        }
        _ => {
            let column = column(asked)?.ok_or_else(unsupported)?;
            let test = Test::new(column, Comparison::Equal, &is.value());
            Ok(vec![vec![test.map_err(refused)?]])
        }
    }
}

/// The cases in which it is as `is` says that `column` is one of `list`.
fn listed(column: &Name, list: &[Expr], is: Sought) -> Result<Vec<Case>, Refused> {
    let mut values = Vec::new();
    let mut asker = None;
    for one in list {
        match beside(one)? {
            Beside::Asker => asker = Some(Beside::Asker),
            Beside::Value(value) => values.push(value),
        }
    }
    let asker = asker.map(|asker| test(column.clone(), is.of(Comparison::Equal), asker));
    let asker = asker.transpose()?;
    Ok(match is {
        Sought::True => {
            let one = (!values.is_empty())
                .then(|| Test::any(column.clone(), Comparison::Equal, &values))
                .transpose()
                .map_err(refused)?;
            asker
                .into_iter()
                .chain(one)
                .map(|test| vec![test])
                .collect()
        }
        Sought::False => {
            let none = values.iter();
            let none = none.map(|value| Test::new(column.clone(), Comparison::Unequal, value));
            let mut none: Case = none.collect::<Result<_, _>>().map_err(refused)?;
            none.extend(asker);
            vec![none]
        }
    })
}

/// That `column` compares so with what is beside it.
fn test(column: Name, comparison: Comparison, other: Beside) -> Result<Test, Refused> {
    match other {
        Beside::Asker if comparison == Comparison::Equal => Ok(Test::asker(column)),
        Beside::Asker => Err(Refused::Unsupported(
            "CURRENT_USER with anything but = in a permit".to_owned(),
        )),
        Beside::Value(value) => Test::new(column, comparison, &value).map_err(refused),
    }
}

/// The cases in which one of `left` is so and one of `right`.
fn both(left: &[Case], right: &[Case]) -> Result<Vec<Case>, Refused> {
    let each = left.iter().flat_map(|one| {
        let with = |other: &Case| one.iter().chain(other).cloned().collect();
        right.iter().map(with)
    });
    few(each.collect())
}

/// `cases`, unless there are too many.
fn few(cases: Vec<Case>) -> Result<Vec<Case>, Refused> {
    if cases.len() <= MOST {
        Ok(cases)
    } else {
        Err(Refused::Unsupported(format!(
            "a permit WHERE one of more than {MOST} things is so"
        )))
    }
}

/// The column that `expr` is, if it is one of the row.
fn column(expr: &Expr) -> Result<Option<Name>, Refused> {
    if let ExprKind::PropertyAccess { expr: of, property } = &expr.kind
        && matches!(of.kind, ExprKind::Variable(_))
    {
        return named(property).map(Some);
    }
    Ok(None)
}

/// What `expr` is, which is to say nothing of the row.
fn beside(expr: &Expr) -> Result<Beside, Refused> {
    if matches!(expr.kind, ExprKind::SessionUser) {
        return Ok(Beside::Asker);
    }
    let made = lower::preset(expr, &Catalog::default(), &BTreeMap::new());
    let value = constant(&made.map_err(|_| unsupported())?);
    let value = value.map_err(|why| Refused::Unsupported(why.to_string()))?;
    Ok(Beside::Value(value))
}
