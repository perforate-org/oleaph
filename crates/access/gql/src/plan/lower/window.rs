//! From a window of the planner's to the step that fills in what it makes.

use leaph_gql::ast::{WindowFunction, WindowStatement};

use super::expr::Terms;
use super::names::Scope;
use super::{Refused, Step};
use crate::plan::window::{Made, Window};

/// The step that is `window` of the rows of `scope`, which has its variables
/// from then on.
pub(super) fn window(
    terms: &mut Terms<'_>,
    window: &WindowStatement,
    scope: &mut Scope,
) -> Result<Step, Refused> {
    let by = terms.exprs(&window.partition_by, scope)?;
    let order = window.order_by.as_ref();
    let order = order.map(|clause| terms.order(clause, scope)).transpose()?;
    let mut made = Vec::with_capacity(window.items.len());
    for item in &window.items {
        let function = if let WindowFunction::Aggregate(aggregate) = &item.function {
            WindowFunction::Aggregate(terms.folded(aggregate, scope)?)
        } else {
            let none = |_: &_| Err(Refused::unsupported("this window function"));
            item.function
                .try_map(|expr| terms.expr(expr, scope), none)?
        };
        let frame = item.frame.try_map(|offset| terms.expr(offset, scope))?;
        made.push((&item.variable, Made { function, frame }));
    }
    // None of them sees another.
    let made = made.into_iter();
    Ok(Step::Window(Box::new(Window {
        by,
        order: order.unwrap_or_default(),
        made: made.map(|(name, made)| (scope.bind(name), made)).collect(),
    })))
}
