//! Procedures that draw a value for each row.

use std::collections::BTreeSet;

use leaph_gql::Value;
use leaph_gql::ast::{self, Keyword, ValueType};
use leaph_gql::postgres::Drawn;
use leaph_gql_planner::plan::PlanOp;

use super::expr::Terms;
use super::names::Scope;
use super::{Purpose, Refused, refused};
use crate::catalog::table::column::preset::Uuids;
use crate::catalog::table::sequence::Sequence;
use crate::plan::change::Drawing;
use crate::plan::expr::{Expr, Function};
use crate::plan::{Slot, Step};

/// What lowers a call of a procedure that draws.
pub(super) struct Draws<'l, 'q> {
    purpose: Purpose,
    terms: &'l mut Terms<'q>,
    /// Those that are found by their names.
    sequences: &'l mut BTreeSet<Sequence>,
}

impl<'l, 'q> Draws<'l, 'q> {
    /// That by `terms`, for a query of `purpose`, which notes in `sequences`
    /// those that it finds.
    pub(super) const fn new(
        purpose: Purpose,
        terms: &'l mut Terms<'q>,
        sequences: &'l mut BTreeSet<Sequence>,
    ) -> Self {
        Self {
            purpose,
            terms,
            sequences,
        }
    }

    /// The steps that bind what the procedure called by `op` draws, if it is one that does.
    pub(super) fn steps(&mut self, op: &PlanOp, scope: &mut Scope) -> Result<Vec<Step>, Refused> {
        let PlanOp::CallProcedure {
            name,
            args,
            yield_columns: Some(columns),
            ..
        } = op
        else {
            return Err(refused(op));
        };
        let [name] = &**name else {
            return Err(refused(op));
        };
        let drawn = Drawn::named(name).ok_or_else(|| refused(op))?;
        let drawing = self.drawing(drawn, args, scope)?;
        let mut steps = Vec::new();
        let mut first: Option<Slot> = None;
        for column in columns {
            if &*column.name != Drawn::VALUE {
                return Err(Refused::Unbound(column.name.to_string()));
            }
            let slot = scope.bind(column.alias.as_ref().unwrap_or(&column.name));
            // All of them are of the one call.
            steps.push(match (first, &drawing) {
                (Some(first), _) => Step::Let(slot, Expr::Bound(first)),
                (None, Some(drawing)) => Step::Draw(slot, drawing.clone()),
                (None, None) => Step::Let(slot, Expr::Constant(Value::Null)),
            });
            first = first.or(Some(slot));
        }
        Ok(steps)
    }

    /// What `drawn` draws by `args`; `None` when that is null.
    fn drawing(
        &mut self,
        drawn: Drawn,
        args: &[ast::Expr],
        scope: &mut Scope,
    ) -> Result<Option<Drawing>, Refused> {
        Ok(match (drawn, args) {
            (Drawn::RandomUuid, []) => Some(Drawing::Uuid(Uuids::Random)),
            (Drawn::TimelyUuid, []) => Some(Drawing::Uuid(Uuids::Timely)),
            (Drawn::Random, []) => Some(Drawing::Fraction),
            (Drawn::Next, [names]) => self.sequence(names, scope)?.map(Drawing::Next),
            (Drawn::Last, [names]) => {
                let sequence = self.named(names, scope)?;
                // Whoever takes rows of it further is to find it as well.
                if let Some(sequence) = sequence {
                    self.terms.counted_by(sequence);
                }
                sequence.map(Drawing::Last)
            }
            (Drawn::Set, [names, number, is_given]) => {
                let sequence = self.sequence(names, scope)?;
                let number = Box::new(self.terms.expr(number, scope)?);
                let long = ValueType::Int64 {
                    keyword: Keyword::new("INT64"),
                };
                let number = Expr::Cast(number, long);
                let is_given = self.terms.expr(is_given, scope)?;
                sequence.map(|sequence| Drawing::Set(sequence, Box::new([number, is_given])))
            }
            (Drawn::Notify, [channel, payload]) => {
                if matches!(self.purpose, Purpose::Read(_)) {
                    let what = "a notice by a query that only reads";
                    return Err(Refused::unsupported(what));
                }
                let mut text =
                    |expr| Ok(Expr::Cast(Box::new(self.terms.expr(expr, scope)?), whole()));
                Some(Drawing::Notice(Box::new([text(channel)?, text(payload)?])))
            }
            _ => return Err(Refused::unsupported("a call with these arguments")),
        })
    }

    /// The sequence that `names` come to: its own name, or those of a table
    /// and of its column that it numbers. `None` when any of them is null.
    fn sequence(
        &mut self,
        names: &ast::Expr,
        scope: &mut Scope,
    ) -> Result<Option<Sequence>, Refused> {
        if matches!(self.purpose, Purpose::Read(_)) {
            return Err(Refused::unsupported(
                "a sequence in a query that only reads",
            ));
        }
        self.named(names, scope)
    }

    /// As [`Self::sequence`], for what takes no number of it.
    fn named(&mut self, names: &ast::Expr, scope: &mut Scope) -> Result<Option<Sequence>, Refused> {
        let names = self.terms.expr(names, scope)?;
        let Expr::Apply(Function::List, names) = &names else {
            return Err(Refused::unsupported("a sequence that nothing names"));
        };
        if names.iter().any(is_null) {
            return Ok(None);
        }
        let texts = names.iter().map(text).collect::<Option<Vec<_>>>();
        let texts = texts.ok_or_else(|| Refused::unsupported("a sequence that each row names"))?;
        let found = self.terms.catalog().sequence_by(&texts);
        let found = found.map_err(Refused::NoSequence)?;
        self.sequences.extend(found);
        Ok(found)
    }
}

/// The type of any text.
const fn whole() -> ValueType {
    ValueType::String {
        min_length: None,
        max_length: None,
    }
}

/// Whether `expr` is a null that is written.
fn is_null(expr: &Expr) -> bool {
    if let Expr::Cast(of, _) = expr {
        return is_null(of);
    }
    *expr == Expr::Constant(Value::Null)
}

/// The text that `expr` is, when it is one that is written.
fn text(expr: &Expr) -> Option<&str> {
    if let Expr::Cast(of, kind) = expr {
        return (*kind == whole()).then(|| text(of)).flatten();
    }
    if let Expr::Constant(Value::Text(text)) = expr {
        return Some(text);
    }
    None
}
