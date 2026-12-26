//! From the planner's operators that change the graph to steps.

use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::{ExprKind, PropertyMapWrite};
use leaph_gql::types::EdgeDirection;
use leaph_gql_planner::plan::{PlanOp, PropertyAssignment, RemovePlanItem, SetPlanItem};
use oleaph_data::PropertyId;

use super::Refused;
use super::expr::Terms;
use super::names::Scope;
use crate::catalog::table::Rows;
use crate::plan::change::{Change, Leaving, Merge, Rewrite};
use crate::plan::expr::{Expr, Property};
use crate::plan::{Landing, Slot, Step};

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
            properties,
            ..
        }
        | PlanOp::InsertEdge {
            variable,
            properties,
            ..
        } => {
            // What it is given is of the row before it has the new one.
            let properties = assigned(terms, properties, scope)?;
            let slot = match variable {
                Some(name) => scope.bind(name),
                None => scope.fresh(),
            };
            added(terms, op, (slot, properties), scope)?
        }
        PlanOp::SetProperties { items } => Change::Rewrite(sets(terms, items, scope)?),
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
        other => return Err(super::refused(other)),
    };
    steps.push(Step::Change(change));
    Ok(())
}

/// What becomes of rows that were matched with a pattern: the operators of
/// `on_create` make it, whose rows are of the scope there until they have
/// it. `scope` has what the matcher finds.
pub(super) fn merge(
    terms: &mut Terms<'_>,
    on_match: &[PlanOp],
    (on_create, mut before): (&[PlanOp], Scope),
    scope: &mut Scope,
) -> Result<Merge, Refused> {
    let mut merge = Merge {
        ends: Vec::new(),
        with: Vec::new(),
        new: Vec::new(),
        on_match: written(terms, on_match, scope)?,
        on_create: Vec::new(),
    };
    let is_new = |op: &&PlanOp| !matches!(op, PlanOp::SetProperties { .. });
    let (new, rest): (Vec<_>, Vec<_>) = on_create.iter().partition(is_new);
    for op in new {
        let (PlanOp::InsertVertex {
            variable,
            properties,
            ..
        }
        | PlanOp::InsertEdge {
            variable,
            properties,
            ..
        }) = op
        else {
            return Err(super::refused(op));
        };
        // Rows are told apart by it, so it is of the row before any of the
        // pattern is made.
        let properties = assigned(terms, properties, &mut before)?;
        merge
            .with
            .extend(properties.iter().map(|(_, value)| value.clone()));
        let slot = match variable.as_deref().map(|name| scope.land(name)) {
            Some(Landing::Fill(slot) | Landing::Meet(slot)) => slot,
            None => scope.fresh(),
        };
        if let PlanOp::InsertEdge { src, dst, .. } = op {
            let ends = [src, dst].map(|end| before.slot(end));
            merge.ends.extend(ends.into_iter().flatten());
        }
        let change = added(terms, op, (slot, properties), scope)?;
        merge.new.push((slot, change));
    }
    merge.on_create = written(terms, rest, scope)?;
    Ok(merge)
}

/// What `ops`, each a `SET`, write.
fn written<'o>(
    terms: &mut Terms<'_>,
    ops: impl IntoIterator<Item = &'o PlanOp>,
    scope: &mut Scope,
) -> Result<Vec<(Slot, Rewrite)>, Refused> {
    let mut all = Vec::new();
    for op in ops {
        let PlanOp::SetProperties { items } = op else {
            return Err(super::refused(op));
        };
        all.extend(sets(terms, items, scope)?);
    }
    Ok(all)
}

/// The new vertex or edge of `op`, with a place and properties.
fn added(
    terms: &mut Terms<'_>,
    op: &PlanOp,
    (slot, properties): (Slot, Vec<(PropertyId, Expr)>),
    scope: &Scope,
) -> Result<Change, Refused> {
    if let PlanOp::InsertVertex { labels, .. } = op {
        let labels = labels.iter().map(|label| terms.new_node_label(label));
        let labels: Vec<_> = labels.collect::<Result<_, _>>()?;
        let tables: Vec<_> = labels.iter().copied().map(Rows::Nodes).collect();
        return Ok(Change::Node {
            slot,
            labels,
            properties: with_presets(terms, properties, &tables)?,
        });
    }
    let PlanOp::InsertEdge {
        src,
        dst,
        direction,
        labels,
        ..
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
    let label = terms.new_edge_label(label)?;
    Ok(Change::Edge {
        slot,
        from,
        label,
        to,
        properties: with_presets(terms, properties, &[Rows::Edges(label)])?,
    })
}

/// `properties`, and the defaults of the columns of `tables` that they say
/// nothing of, of the first table that has one.
fn with_presets(
    terms: &Terms<'_>,
    mut properties: Vec<(PropertyId, Expr)>,
    tables: &[Rows],
) -> Result<Vec<(PropertyId, Expr)>, Refused> {
    for table in tables {
        for (property, preset) in terms.presets(*table)? {
            if properties.iter().all(|(given, _)| *given != property) {
                properties.push((property, preset));
            }
        }
    }
    Ok(properties)
}

/// What `items` of a `SET` write.
fn sets(
    terms: &mut Terms<'_>,
    items: &[SetPlanItem],
    scope: &mut Scope,
) -> Result<Vec<(Slot, Rewrite)>, Refused> {
    let mut all = Vec::new();
    for item in items {
        all.extend(set(terms, item, scope)?);
    }
    let presets = presets(terms, &all)?;
    all.extend(presets);
    Ok(all)
}

/// What a vertex that gets a label in `written` has from then on in the
/// columns of the label that have a default, where it has nothing and
/// `written` says nothing of them.
fn presets(
    terms: &Terms<'_>,
    written: &[(Slot, Rewrite)],
) -> Result<Vec<(Slot, Rewrite)>, Refused> {
    let mut presets: Vec<(Slot, Rewrite)> = Vec::new();
    for (slot, rewrite) in written {
        let Rewrite::Label(label) = rewrite else {
            continue;
        };
        for (property, preset) in terms.presets(Rows::Nodes(*label))? {
            let says = |(place, other): &(Slot, Rewrite)| {
                place == slot
                    && match other {
                        Rewrite::Property(given, _) => *given == property,
                        Rewrite::Properties(all) => all.iter().any(|(given, _)| *given == property),
                        Rewrite::Label(_) | Rewrite::Enlist(_) | Rewrite::Unlabel(_) => false,
                    }
            };
            let is_whole = |(place, other): &(Slot, Rewrite)| {
                place == slot && matches!(other, Rewrite::Properties(_))
            };
            if written.iter().chain(&presets).any(says) {
                continue;
            }
            // Nothing is left of what it had where all is written anew.
            let value = if written.iter().any(is_whole) {
                preset
            } else {
                let held = Property {
                    name: Arc::from(""),
                    number: Some(property),
                };
                let held = Expr::Property(Box::new(Expr::Bound(*slot)), held);
                Expr::Coalesce(vec![held, preset])
            };
            presets.push((*slot, Rewrite::Property(property, value)));
        }
    }
    Ok(presets)
}

/// What `item` of a `SET` writes.
fn set(
    terms: &mut Terms<'_>,
    item: &SetPlanItem,
    scope: &mut Scope,
) -> Result<Vec<(Slot, Rewrite)>, Refused> {
    let (variable, rewrites) = match item {
        SetPlanItem::Property {
            variable,
            property,
            value,
        } => {
            let value = terms.expr(value, scope)?;
            let property = terms.new_property(property)?;
            (variable, vec![Rewrite::Property(property, value)])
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
            let fields = fields.iter().map(|(name, field)| {
                let field = terms.expr(field, scope)?;
                Ok((terms.new_property(name)?, field))
            });
            let fields = fields.collect::<Result<Vec<_>, Refused>>()?;
            let rewrites = match write {
                PropertyMapWrite::Replace => vec![Rewrite::Properties(fields)],
                PropertyMapWrite::Merge => {
                    let fields = fields.into_iter();
                    let property = |(property, field)| Rewrite::Property(property, field);
                    fields.map(property).collect()
                }
            };
            (variable, rewrites)
        }
        SetPlanItem::Label { variable, label } => {
            let label = terms.new_node_label(label)?;
            (variable, vec![Rewrite::Label(label)])
        }
    };
    let place = place(variable, scope)?;
    let rewrites = rewrites.into_iter();
    Ok(rewrites.map(|rewrite| (place, rewrite)).collect())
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

/// The place of `variable`.
fn place(variable: &str, scope: &Scope) -> Result<Slot, Refused> {
    let place = scope.slot(variable);
    place.ok_or_else(|| Refused::Unbound(variable.to_owned()))
}
