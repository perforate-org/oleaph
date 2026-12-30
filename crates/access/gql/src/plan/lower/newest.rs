//! How the rows that a recursive query made last are read.

use leaph_gql::ast::ExprKind;
use leaph_gql_planner::PlanOp;

use super::{each_step, times_read};
use crate::plan::{Expr, Slot, Step, Unnested};

/// `ops`, the first of which make rows apart from each other, with the one that reads the
/// rows of the name `newest` before those that it does not go by, whatever a query names
/// first. What they find is then looked for by the newest rows, or once for all of
/// these, and the newest rows are not read again for every row of a table.
pub(super) fn sooner(ops: &[PlanOp], newest: &str) -> Vec<PlanOp> {
    let mut ops = ops.to_vec();
    let at = ops.iter().position(|op| reads(op, newest));
    if let Some(ahead) = at.and_then(|at| ops.get_mut(..=at))
        && ahead.iter().all(is_apart)
    {
        ahead.rotate_right(1);
    }
    if let Some(PlanOp::CartesianProduct { left, right }) = ops.first_mut() {
        if right.iter().any(|op| reads(op, newest)) {
            std::mem::swap(left, right);
        }
        *left = sooner(left, newest);
    }
    ops
}

/// Whether `op` begins with the rows of the name `newest`, and goes by nothing else.
fn reads(op: &PlanOp, newest: &str) -> bool {
    let any = |ops: &[PlanOp]| ops.iter().any(|inner| reads(inner, newest));
    if let PlanOp::For { list, .. } = op {
        matches!(&list.kind, ExprKind::Variable(name) if name.as_str() == newest)
    } else if let PlanOp::InlineProcedureCall {
        sub_plan,
        scope,
        optional: false,
    } = op
    {
        let seen = scope.explicit_vars();
        let is_seen_alone = seen.is_some_and(|seen| seen.iter().all(|name| &**name == newest));
        is_seen_alone && any(sub_plan.ops())
    } else if let PlanOp::CartesianProduct { left, right } = op {
        any(left) || any(right)
    } else {
        false
    }
}

/// Whether as many rows come of `op` for each row, in whatever order it and others like
/// it are carried out.
const fn is_apart(op: &PlanOp) -> bool {
    matches!(
        op,
        PlanOp::NodeScan { .. }
            | PlanOp::For { .. }
            | PlanOp::Filter { .. }
            | PlanOp::PropertyFilter { .. }
            | PlanOp::CartesianProduct { .. }
            | PlanOp::InlineProcedureCall {
                optional: false,
                ..
            }
    )
}

/// Has the step among `steps` that gives a row for each entry of the list in
/// `slot` leave it behind, if nothing else reads it: each row would have all
/// of it with it.
pub(super) fn spend(slot: Slot, steps: &mut [Step]) {
    let mut all = 0_usize;
    each_step(steps, &mut |step| {
        for expr in step.exprs() {
            all = all.saturating_add(times_read(slot, expr));
        }
    });
    if all == 1 {
        each_step(steps, &mut |step| {
            if let Step::Unnest { list, unnested, .. } = step
                && matches!(list, Expr::Bound(read) if *read == slot)
            {
                *unnested = Unnested::Spent(slot);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::parser;
    use leaph_gql_planner::{PlanOp, build_block_plan};

    use super::sooner;

    /// What `query` does after the `LET` that it begins with.
    fn ops(query: &str) -> Vec<PlanOp> {
        let program = parser::parse(query).unwrap();
        let block = program.transaction_activity.unwrap().body.unwrap();
        let plan = build_block_plan(&block, None).unwrap();
        plan.ops().iter().skip(1).cloned().collect()
    }

    /// Whether the first of `ops` is the second once the rows of `t` come sooner.
    fn is_ahead(ops: &[PlanOp]) -> bool {
        let second = ops.get(1).map(|op| format!("{op:?}"));
        assert!(second.is_some(), "{ops:?}");
        sooner(ops, "t").first().map(|op| format!("{op:?}")) == second
    }

    #[test]
    fn what_goes_by_the_newest_rows_alone_comes_first() {
        let query = |seen: &str| {
            ops(&format!(
                "LET t = [1] MATCH (a) CALL ({seen}) {{ FOR x IN t RETURN x }} RETURN a, x"
            ))
        };
        assert!(is_ahead(&query("t")));
        assert!(!is_ahead(&query("a, t")), "it may go by the others too");
        assert!(is_ahead(&ops(
            "LET t = [1] MATCH (a) FOR x IN t RETURN a, x"
        )));
        assert!(!is_ahead(&ops(
            "LET t = [1] MATCH (a) FOR x IN [2] RETURN a, x"
        )));
    }

    #[test]
    fn a_product_with_the_newest_rows_on_either_side_comes_first() {
        let ops = ops("LET t = [1] MATCH (a) FOR x IN t RETURN a, x");
        let [scan, newest, ..] = ops.as_slice() else {
            panic!("{ops:?}");
        };
        let product = |left: &PlanOp, right: &PlanOp| PlanOp::CartesianProduct {
            left: vec![left.clone()],
            right: vec![right.clone()],
        };
        let first = |product: PlanOp| format!("{:?}", sooner(&[scan.clone(), op], "t").first());
        let told = format!("{:?}", Some(product(newest, scan)));
        assert_eq!(first(product(scan, newest)), told);
        assert_eq!(first(product(newest, scan)), told);
        assert!(!is_ahead(&[scan.clone(), product(scan, scan)]));
    }

    #[test]
    fn the_newest_rows_stay_after_what_leaves_rows_out() {
        let ops = ops("LET t = [1] MATCH (a) RETURN a LIMIT 2 NEXT FOR x IN t RETURN a, x");
        let limit = ops.iter().find(|op| matches!(op, PlanOp::Limit { .. }));
        let newest = ops.iter().find(|op| matches!(op, PlanOp::For { .. }));
        assert!(!is_ahead(&[
            limit.unwrap().clone(),
            newest.unwrap().clone()
        ]));
    }
}
