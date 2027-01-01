//! Where a query is headed, as far as it says itself.

use leaph_gql::Value;
use oleaph_graph::GlobalVertexId;

use crate::plan::Step;
use crate::plan::given::Given;
use crate::plan::looking::Alike;
use crate::row::Row;
use crate::run::eval::function;
use crate::run::eval::known::told;

/// The first vertex that `steps` find by its id, as far as their first row
/// says it without the graph, where the query's parameters are `given`.
pub(crate) fn heading(steps: &[Step], given: &Given) -> Option<GlobalVertexId> {
    ahead(steps, &mut Row::default(), given)
}

/// The first of `alike` after steps that made `row`, if they say that.
fn first(alike: &Alike, row: &Row, given: &Given) -> Option<Value> {
    match alike {
        Alike::This(one) => told(one, row, given),
        Alike::Any(all) => told(all.first()?, row, given),
        Alike::In(list) => {
            let Some(Value::List(entries)) = told(list, row, given) else {
                return None;
            };
            entries.into_iter().next()
        }
    }
}

/// As [`heading`], after steps that made `row`. What it lacks is NULL there.
fn ahead(steps: &[Step], row: &mut Row, given: &Given) -> Option<GlobalVertexId> {
    for step in steps {
        let found = match step {
            Step::Seek(_, ids) => {
                first(ids, row, given).and_then(|id| function::vertex(&id).ok()?)
            }
            Step::Let(slot, expr) => {
                row.put(*slot, told(expr, row, given).unwrap_or(Value::Null));
                None
            }
            Step::Unnest { entry, list, .. } => {
                if let Some(Value::List(entries)) = told(list, row, given) {
                    row.put(*entry, entries.into_iter().next().unwrap_or(Value::Null));
                }
                None
            }
            Step::Optional(branch) | Step::Merge(branch, _) => ahead(&branch.steps, row, given),
            Step::Pair { left, right, .. } => {
                ahead(&left.steps, row, given).or_else(|| ahead(&right.steps, row, given))
            }
            Step::Each { steps: inner, .. } => ahead(inner, row, given),
            Step::Beside(beside) => ahead(&beside.steps, row, given),
            Step::Fixpoint(fixpoint) => ahead(&fixpoint.first, row, given),
            Step::Aside(aside) => ahead(&aside.steps, row, given),
            Step::Project(columns, _) => {
                let after = columns
                    .iter()
                    .map(|(slot, expr)| (*slot, told(expr, row, given)));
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
            | Step::Nearest(_)
            | Step::Closest(_)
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
            | Step::Change(..) => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}
