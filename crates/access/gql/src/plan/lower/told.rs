//! What functions of the system say within a query of a graph.
//!
//! A part of the graph has no system to ask. Whoever asks the query calls them
//! before it runs, and gives it what they said as one more parameter.

use std::collections::BTreeMap;

use leaph_gql::Value;
use leaph_gql::postgres::CatalogFunction;
use leaph_gql_eval::cast::eval_cast_expr;

use super::Refused;
use crate::plan::expr::Expr;

/// The parameter that is what was said. No table of the system is called so,
/// since each is called by its schema as well.
pub(super) const SAID: &str = "system.functions";

/// A function of the system, and what it is called with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Call {
    function: CatalogFunction,
    arguments: Vec<Value>,
}

impl Call {
    /// The call of `function` with `arguments`, which are the same for every row.
    pub(super) fn new(function: CatalogFunction, arguments: &[Expr]) -> Result<Self, Refused> {
        let arguments: Option<Vec<_>> = arguments.iter().map(settled).collect();
        let arguments = arguments.ok_or_else(|| {
            let name = function.name();
            Refused::unsupported(format!("{name} of what a row of a table of yours has"))
        })?;
        Ok(Self {
            function,
            arguments,
        })
    }

    /// The function, and what it is called with.
    pub(crate) fn parts(&self) -> (CatalogFunction, &[Value]) {
        (self.function, &self.arguments)
    }

    /// Adds to `parameters` that it comes to `value`.
    pub(crate) fn say(self, value: Value, parameters: &mut BTreeMap<String, Value>) {
        let name = Value::Text(self.function.name().to_owned());
        let said = Value::List(vec![name, Value::List(self.arguments), value]);
        let all = parameters.entry(SAID.to_owned());
        if let Value::List(all) = all.or_insert_with(|| Value::List(Vec::new())) {
            all.push(said);
        }
    }

    /// What it comes to, if `parameters` say so.
    pub(super) fn said<'a>(&self, parameters: &'a BTreeMap<String, Value>) -> Option<&'a Value> {
        let Some(Value::List(all)) = parameters.get(SAID) else {
            return None;
        };
        all.iter().find_map(|said| {
            let Value::List(said) = said else {
                return None;
            };
            let [Value::Text(name), Value::List(arguments), value] = said.as_slice() else {
                return None;
            };
            let is_it = name == self.function.name() && *arguments == self.arguments;
            is_it.then_some(value)
        })
    }
}

/// What `expr` is for every row alike.
fn settled(expr: &Expr) -> Option<Value> {
    if let Expr::Constant(value) = expr {
        return Some(value.clone());
    }
    if let Expr::Cast(of, target) = expr {
        return eval_cast_expr(settled(of)?, target).ok();
    }
    let Expr::Local(zone, of) = expr else {
        return None;
    };
    let Expr::Cast(of, target) = &**of else {
        return None;
    };
    zone.cast(settled(of)?, target).ok()
}
