//! Where a query is headed, as far as it says itself.

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use crate::plan::Step;
use crate::row::Row;
use crate::run::eval::function;
use crate::run::eval::known::told;

/// The first vertex that `steps` find by its id, as far as their first row
/// says it without the graph.
pub(crate) fn heading(steps: &[Step]) -> Option<GlobalVertexId> {
    ahead(steps, &mut Row::default())
}

/// As [`heading`], after steps that made `row`. What it lacks is NULL there.
fn ahead(steps: &[Step], row: &mut Row) -> Option<GlobalVertexId> {
    for step in steps {
        let found = match step {
            Step::Seek(_, id) => told(id, row).and_then(|id| function::vertex(&id).ok()?),
            Step::Let(slot, expr) => {
                row.put(*slot, told(expr, row).unwrap_or(Value::Null));
                None
            }
            Step::Unnest { entry, list, .. } => {
                if let Some(Value::List(entries)) = told(list, row) {
                    row.put(*entry, entries.into_iter().next().unwrap_or(Value::Null));
                }
                None
            }
            Step::Optional(branch) | Step::Merge(branch, _) => ahead(&branch.steps, row),
            Step::Pair { left, right, .. } => {
                ahead(&left.steps, row).or_else(|| ahead(&right.steps, row))
            }
            Step::Each { steps: inner, .. } => ahead(inner, row),
            Step::Beside(beside) => ahead(&beside.steps, row),
            Step::Fixpoint(fixpoint) => ahead(&fixpoint.first, row),
            Step::Aside(aside) => ahead(&aside.steps, row),
            Step::Project(columns, _) => {
                let after = columns.iter().map(|(slot, expr)| (*slot, told(expr, row)));
                let after: Vec<_> = after.collect();
                for (slot, value) in after {
                    row.put(slot, value.unwrap_or(Value::Null));
                }
                None
            }
            Step::Scan(..)
            | Step::Census(..)
            | Step::Lookup(..)
            | Step::Worded(_)
            | Step::Hop(_)
            | Step::Search(_)
            | Step::Tally(..)
            | Step::Along(..)
            | Step::Near(..)
            | Step::Page(..)
            | Step::Leading(_)
            | Step::Filter(_)
            | Step::Score(_)
            | Step::DistinctEdges(_)
            | Step::DistinctNodes(..)
            | Step::Fold { .. }
            | Step::Alike { .. }
            | Step::Window(_)
            | Step::Sort(_)
            | Step::Slice { .. }
            | Step::Combine { .. }
            | Step::Current
            | Step::Draw(..)
            | Step::Change(_) => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}
