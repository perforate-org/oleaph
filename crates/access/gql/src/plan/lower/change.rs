//! From the planner's operators that change the graph to steps.

use leaph_gql::Value;
use leaph_gql::ast::{ExprKind, PropertyMapWrite};
use leaph_gql::types::EdgeDirection;
use leaph_gql_planner::plan::{PlanOp, PropertyAssignment, RemovePlanItem, SetPlanItem};
use oleaph_data::PropertyId;

use super::Refused;
use super::expr::Terms;
use super::names::Scope;
use crate::plan::change::{Change, Leaving, Rewrite};
use crate::plan::expr::Expr;
use crate::plan::{Slot, Step};

/// Adds the step of `op`, which changes the graph, to `steps`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "an operator not named here, or one added later, is refused"
)]
pub(super) fn change(
    terms: &mut Terms<'_>,
    op: &PlanOp,
    scope: &mut Scope,
    steps: &mut Vec<Step>,
) -> Result<(), Refused> {
    let change = match op {
        PlanOp::InsertVertex {
            variable,
            labels,
            properties,
        } => {
            let labels = labels.iter().map(|label| terms.new_node_label(label));
            let labels = labels.collect::<Result<_, _>>()?;
            // What it is given is of the row before it has the node.
            let properties = assigned(terms, properties, scope)?;
            Change::Node {
                slot: bound(variable.as_deref(), scope),
                labels,
                properties,
            }
        }
        PlanOp::InsertEdge { .. } => edge(terms, op, scope)?,
        PlanOp::SetProperties { items } => {
            let items = items.iter().map(|item| set(terms, item, scope));
            Change::Rewrite(items.collect::<Result<_, _>>()?)
        }
        PlanOp::RemoveProperties { items } => {
            let items = items
                .iter()
                .filter_map(|item| remove(terms, item, scope).transpose());
            Change::Rewrite(items.collect::<Result<_, _>>()?)
        }
        PlanOp::DetachDeleteVertex { variable } => {
            return delete(variable, Leaving::WithEdges, scope, steps);
        }
        PlanOp::DeleteVertex { variable } | PlanOp::DeleteEdge { variable } => {
            return delete(variable, Leaving::Bare, scope, steps);
        }
        _ => return Err(Refused::unsupported("MERGE")),
    };
    steps.push(Step::Change(change));
    Ok(())
}

/// The new edge of `op`.
fn edge(terms: &mut Terms<'_>, op: &PlanOp, scope: &mut Scope) -> Result<Change, Refused> {
    let PlanOp::InsertEdge {
        variable,
        src,
        dst,
        direction,
        labels,
        properties,
    } = op
    else {
        return Err(super::refused(op));
    };
    let [label] = labels.as_slice() else {
        return Err(Refused::unsupported("a new edge without just one label"));
    };
    let (src, dst) = (place(src, scope)?, place(dst, scope)?);
    let (from, to) = match direction {
        EdgeDirection::PointingRight => (src, dst),
        EdgeDirection::PointingLeft => (dst, src),
        EdgeDirection::Undirected
        | EdgeDirection::LeftOrUndirected
        | EdgeDirection::UndirectedOrRight
        | EdgeDirection::LeftOrRight
        | EdgeDirection::AnyDirection => {
            return Err(Refused::unsupported("an undirected edge"));
        }
    };
    // What it is given is of the row before it has the edge.
    let properties = assigned(terms, properties, scope)?;
    Ok(Change::Edge {
        slot: bound(variable.as_deref(), scope),
        from,
        label: terms.new_edge_label(label)?,
        to,
        properties,
    })
}

/// What `item` of a `SET` writes.
fn set(
    terms: &mut Terms<'_>,
    item: &SetPlanItem,
    scope: &mut Scope,
) -> Result<(Slot, Rewrite), Refused> {
    Ok(match item {
        SetPlanItem::Property {
            variable,
            property,
            value,
        } => {
            let value = terms.expr(value, scope)?;
            let property = terms.new_property(property)?;
            (place(variable, scope)?, Rewrite::Property(property, value))
        }
        SetPlanItem::AllProperties {
            variable,
            value,
            write,
        } => {
            let (ExprKind::RecordLiteral(fields) | ExprKind::RecordConstructor(fields)) =
                &value.kind
            else {
                return Err(Refused::unsupported("SET of properties not written out"));
            };
            if *write != PropertyMapWrite::Replace {
                return Err(Refused::unsupported("SET +="));
            }
            let fields = fields.iter().map(|(name, field)| {
                let field = terms.expr(field, scope)?;
                Ok((terms.new_property(name)?, field))
            });
            let fields = fields.collect::<Result<_, Refused>>()?;
            (place(variable, scope)?, Rewrite::Properties(fields))
        }
        SetPlanItem::Label { variable, label } => {
            let label = terms.new_node_label(label)?;
            (place(variable, scope)?, Rewrite::Label(label))
        }
    })
}

/// What `item` of a `REMOVE` takes away; nothing when nothing goes by
/// its name.
fn remove(
    terms: &mut Terms<'_>,
    item: &RemovePlanItem,
    scope: &Scope,
) -> Result<Option<(Slot, Rewrite)>, Refused> {
    let (variable, rewrite) = match item {
        RemovePlanItem::Property { variable, property } => {
            let property = terms.known_property(property);
            let nothing = Expr::Constant(Value::Null);
            let rewrite = property.map(|property| Rewrite::Property(property, nothing));
            (variable, rewrite)
        }
        RemovePlanItem::Label { variable, label } => {
            let label = terms.known_node_label(label);
            (variable, label.map(Rewrite::Unlabel))
        }
    };
    let place = place(variable, scope)?;
    Ok(rewrite.map(|rewrite| (place, rewrite)))
}

/// The properties `assigned` to something new.
fn assigned(
    terms: &mut Terms<'_>,
    assigned: &[PropertyAssignment],
    scope: &mut Scope,
) -> Result<Vec<(PropertyId, Expr)>, Refused> {
    let assigned = assigned.iter().map(|property| {
        let value = terms.expr(&property.value, scope)?;
        Ok((terms.new_property(&property.name)?, value))
    });
    assigned.collect()
}

/// Adds the deletion of `variable` to `steps`: to the step before, if that
/// deletes too, for a vertex may go when the last of its edges goes beside
/// it.
fn delete(
    variable: &str,
    leaving: Leaving,
    scope: &Scope,
    steps: &mut Vec<Step>,
) -> Result<(), Refused> {
    let gone = (place(variable, scope)?, leaving);
    if let Some(Step::Change(Change::Delete(all))) = steps.last_mut() {
        all.push(gone);
    } else {
        steps.push(Step::Change(Change::Delete(vec![gone])));
    }
    Ok(())
}

/// A place for something new, which `variable` stands for if it has one.
fn bound(variable: Option<&str>, scope: &mut Scope) -> Slot {
    match variable {
        Some(name) => scope.bind(name),
        None => scope.fresh(),
    }
}

/// The place of `variable`.
fn place(variable: &str, scope: &Scope) -> Result<Slot, Refused> {
    let place = scope.slot(variable);
    place.ok_or_else(|| Refused::Unbound(variable.to_owned()))
}
