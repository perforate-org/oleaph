//! From the planner's operators that change the graph to steps.

use std::collections::BTreeSet;
use std::slice;
use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::{self, ExprKind, PropertyMapWrite};
use leaph_gql::types::EdgeDirection;
use leaph_gql_planner::plan::{
    KeyPart, MergeBy, OnConflict, Overriding, PlanOp, PropertyAssignment, RemovePlanItem, RowKey,
    SetPlanItem, Str, YieldColumn,
};
use leaph_sql::schema::BEFORE_INSERT;
use oleaph_data::PropertyId;

use super::Refused;
use super::expr::{Filler, Terms, is_there};
use super::names::Scope;
use crate::catalog::table::Rows;
use crate::catalog::table::preset::{Giving, Mint};
use crate::plan::change::{Apart, Change, Fresh, Leaving, Left, Merge, Met, Rewrite};
use crate::plan::expr::{Expr, Property, Told};
use crate::plan::{Landing, Slot, Step};

/// Places that are to have something made for the row before they are asked
/// for, each with what that is.
type Mints = Vec<(Slot, Mint)>;

/// Adds the step of `op`, which changes the graph, to `steps`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "an operator not named here, or one added later, is refused"
)]
pub(super) fn change(
    terms: &mut Terms<'_>,
    (op, rest): (&PlanOp, &[PlanOp]),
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
            let (mut change, mints) = added(terms, op, (slot, properties), scope)?;
            let is_of = |step: &Step, end| matches!(step, Step::Change(Change::Node { slot: new, .. }, _) if *new == end);
            know_ends(&mut change, |end| steps.iter().any(|step| is_of(step, end)));
            mint(mints, steps);
            change
        }
        PlanOp::SetProperties { items } => {
            let (all, mints) = sets(terms, items, scope)?;
            mint(mints, steps);
            Change::Rewrite(all)
        }
        PlanOp::RemoveProperties { items } => {
            let items = items
                .iter()
                .filter_map(|item| remove(terms, item, scope).transpose());
            Change::Rewrite(items.collect::<Result<_, _>>()?)
        }
        PlanOp::DetachDeleteVertex { variable } => {
            return delete((variable, Leaving::WithEdges), terms.left(), scope, steps);
        }
        PlanOp::DeleteVertex { variable } | PlanOp::DeleteEdge { variable } => {
            return delete((variable, Leaving::Bare), terms.left(), scope, steps);
        }
        other => return Err(super::refused(other)),
    };
    steps.push(Step::Change(change, left(terms, op, rest)));
    Ok(())
}

/// What becomes of a row that `op`, before `rest`, is not done to. In SQL each row is of what
/// the statement is about, but for one that holds several that `rest` has a row each of.
fn left(terms: &Terms<'_>, op: &PlanOp, rest: &[PlanOp]) -> Left {
    let (PlanOp::InsertVertex { variable, .. } | PlanOp::InsertEdge { variable, .. }) = op else {
        return terms.left();
    };
    let Some(variable) = variable else {
        return Left::Kept;
    };
    let is_it =
        |one: &ast::Expr| matches!(&one.kind, ExprKind::Variable(name) if **name == **variable);
    let is_among = |after: &PlanOp| {
        let PlanOp::For { list, .. } = after else {
            return false;
        };
        matches!(&list.kind, ExprKind::ListLiteral(all) if all.iter().any(is_it))
    };
    if rest.iter().any(is_among) {
        Left::Kept
    } else {
        terms.left()
    }
}

/// The condition on `entry`, which `list` has, that a trigger did not leave it out, where the
/// list is of new rows of a table that has any.
pub(super) fn is_made(
    terms: &Terms<'_>,
    (entry, list): (Slot, &ast::Expr),
    (scope, steps): (&Scope, &[Step]),
) -> Option<Step> {
    let (ExprKind::ListLiteral(all), Left::Dropped) = (&list.kind, terms.left()) else {
        return None;
    };
    let ExprKind::Variable(first) = &all.first()?.kind else {
        return None;
    };
    let first = scope.slot(first)?;
    let mut steps = steps.iter();
    let rows = steps.find_map(|step| {
        if let Step::Change(Change::Node { slot, labels, .. }, _) = step
            && *slot == first
        {
            return Some(labels.iter().copied().map(Rows::Nodes).collect());
        }
        if let Step::Change(Change::Edge { slot, label, .. }, _) = step
            && *slot == first
        {
            return Some(vec![Rows::Edges(*label)]);
        }
        None
    });
    let mut rows = rows.unwrap_or_else(Vec::new).into_iter();
    let has_triggers = rows.any(|rows| terms.has_triggers(rows));
    has_triggers.then(|| Step::Filter(vec![is_there(Expr::Bound(entry))]))
}

/// Has `change` know which of its ends are new too, as `is_new` says.
fn know_ends(change: &mut Change, is_new: impl Fn(Slot) -> bool) {
    if let Change::Edge { from, to, ends, .. } = change {
        ends.extend([*from, *to].into_iter().filter(|end| is_new(*end)));
    }
}

/// Has `steps` make `mints` for the rows, together with those for the changes
/// just before: a statement asks for all of them at once.
fn mint(mints: Mints, steps: &mut Vec<Step>) {
    if mints.is_empty() {
        return;
    }
    for step in steps.iter_mut().rev() {
        let Step::Change(change, _) = step else {
            break;
        };
        match change {
            Change::Mint(all) => return all.extend(mints),
            // It neither adds rows nor takes any away.
            Change::Node { .. } | Change::Edge { .. } => {}
            Change::React(_)
            | Change::Rewrite(_)
            | Change::Delete(_)
            | Change::Join(..)
            | Change::Close(_) => break,
        }
    }
    steps.push(Step::Change(Change::Mint(mints), Left::Kept));
}

/// What becomes of rows that were matched with a pattern: the operators of
/// `on_create` make it, whose rows are of the scope there until they have
/// it. `scope` has what the matcher finds.
pub(super) fn merge(
    terms: &mut Terms<'_>,
    (by, on_match): (&MergeBy, &[PlanOp]),
    (on_create, mut before): (&[PlanOp], Scope),
    scope: &mut Scope,
) -> Result<Merge, Refused> {
    let (conditions, on_match) = match on_match {
        [PlanOp::Filter { condition }, rest @ ..] => (slice::from_ref(condition), rest),
        all => (&[][..], all),
    };
    let conditions = terms.exprs(conditions, scope)?;
    let on_match = written(terms, on_match, scope)?;
    let (mut ends, mut with, mut made) = (Vec::new(), Vec::new(), Vec::new());
    let is_new = |op: &&PlanOp| !matches!(op, PlanOp::SetProperties { .. });
    let (new, rest): (Vec<_>, Vec<_>) = on_create.iter().partition(is_new);
    for op in new {
        let (PlanOp::InsertVertex {
            variable,
            properties: named,
            ..
        }
        | PlanOp::InsertEdge {
            variable,
            properties: named,
            ..
        }) = op
        else {
            return Err(super::refused(op));
        };
        // Rows are told apart by it, so it is of the row before any of the
        // pattern is made.
        let properties = assigned(terms, named, &mut before)?;
        let told = named.iter().zip(&properties);
        with.extend(told.map(|(property, (_, value))| (&property.name, value.clone())));
        let slot = match variable.as_deref().map(|name| scope.land(name)) {
            Some(Landing::Fill(slot) | Landing::Meet(slot)) => slot,
            None => scope.fresh(),
        };
        if let PlanOp::InsertEdge { src, dst, .. } = op {
            let between = [src, dst].map(|end| before.slot(end));
            ends.extend(between.into_iter().flatten());
        }
        let (mut change, mints) = added(terms, op, (slot, properties), scope)?;
        know_ends(&mut change, |end| {
            made.iter().any(|(there, _)| *there == end)
        });
        let mints = mints.into_iter();
        let mints = mints.map(|(place, of)| (place, Change::Mint(vec![(place, of)])));
        made.extend(mints.chain([(slot, change)]));
    }
    let apart = match by {
        MergeBy::Pattern => {
            let with = with.into_iter().map(|(_, value)| value).collect();
            Apart::Whole { ends, with }
        }
        MergeBy::Keys { keys, met } => {
            let keys = keys.iter().map(|key| apart(terms, key, &with, &mut before));
            let keys = keys.collect::<Result<_, _>>()?;
            let met = match (met, made.last()) {
                (OnConflict::Update, Some((slot, _))) => Met::Written(*slot, conditions),
                (OnConflict::Skip | OnConflict::Update, _) => Met::Dropped,
            };
            Apart::Keys(keys, met)
        }
    };
    Ok(Merge {
        apart,
        new: made,
        on_match,
        on_create: written(terms, rest, scope)?,
    })
}

/// What tells a row by `key`, which has these values `with` it. It is NULL, and so
/// shared with none, where the key is not of the row.
fn apart(
    terms: &mut Terms<'_>,
    key: &RowKey,
    with: &[(&Str, Expr)],
    scope: &mut Scope,
) -> Result<Vec<Expr>, Refused> {
    let mut parts = Vec::new();
    for part in &key.parts {
        let value = match part {
            KeyPart::Property(property) => {
                let mut with = with.iter();
                let value = with.find(|(name, _)| *name == property);
                value.map(|(_, value)| value.clone())
            }
            KeyPart::Computed(value) => Some(terms.expr(value, scope)?),
        };
        parts.extend(value);
    }
    if let Some(among) = &key.among {
        let is_among = terms.expr(among, scope)?;
        let null = || Box::new(Expr::Constant(Value::Null));
        let only = |part| Expr::Case(vec![(is_among.clone(), part)], null());
        parts = parts.into_iter().map(only).collect();
    }
    Ok(parts)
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
        let (more, mints) = sets(terms, items, scope)?;
        if !mints.is_empty() {
            let what = "a MERGE that puts something into a table that makes something for each row";
            return Err(Refused::unsupported(what));
        }
        all.extend(more);
    }
    Ok(all)
}

/// The new vertex or edge of `op`, with a place and properties, and what it
/// needs made.
fn added(
    terms: &mut Terms<'_>,
    op: &PlanOp,
    (slot, properties): (Slot, Vec<(PropertyId, Expr)>),
    scope: &mut Scope,
) -> Result<(Change, Mints), Refused> {
    if let PlanOp::InsertVertex {
        labels, overriding, ..
    } = op
    {
        let labels = labels.iter().map(|label| terms.new_node_label(label));
        let labels: Vec<_> = labels.collect::<Result<_, _>>()?;
        let tables: Vec<_> = labels.iter().copied().map(Rows::Nodes).collect();
        let made = terms.made(&properties);
        let (properties, mints) = with_presets(terms, (properties, *overriding), &tables, scope)?;
        let node = Change::Node {
            slot,
            labels,
            properties,
            made,
        };
        return Ok((node, mints));
    }
    let PlanOp::InsertEdge {
        src,
        dst,
        direction,
        labels,
        overriding,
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
    let (properties, mints) = with_presets(
        terms,
        (properties, *overriding),
        &[Rows::Edges(label)],
        scope,
    )?;
    let edge = Change::Edge {
        slot,
        from,
        label,
        to,
        ends: Vec::new(),
        properties,
    };
    Ok((edge, mints))
}

/// What is `said`, and the defaults of the columns of `tables` that this says
/// nothing of, of the first table that has one, with the mints for them. It is
/// up to `overriding` whether they say something of a column that is numbered.
fn with_presets(
    terms: &mut Terms<'_>,
    (mut said, overriding): (Vec<(PropertyId, Expr)>, Overriding),
    tables: &[Rows],
    scope: &mut Scope,
) -> Result<(Fresh, Mints), Refused> {
    let mut mints = Mints::new();
    let mut presets: Vec<(PropertyId, Expr)> = Vec::new();
    if overriding == Overriding::User {
        for table in tables {
            let mut numbered = terms.presets(*table)?;
            numbered.retain(|(_, filler)| filler.is_identity());
            said.retain(|(given, _)| numbered.iter().all(|(preset, _)| preset != given));
        }
    }
    // `DEFAULT` is nothing where the column is computed.
    let is_nothing = |value: &Expr| matches!(value, Expr::Constant(Value::Null));
    for table in tables {
        let mut computed = terms.presets(*table)?;
        computed.retain(|(_, filler)| matches!(filler, Filler::Computed));
        let is_computed = |given| computed.iter().any(|(preset, _)| *preset == given);
        for (_, value) in said.iter_mut().filter(|(given, _)| is_computed(*given)) {
            terms.settle(value);
        }
        said.retain(|(given, value)| !(is_nothing(value) && is_computed(*given)));
    }
    // Of a column that two tables have, the second has what the first gives.
    let given: BTreeSet<_> = said.iter().map(|(given, _)| *given).collect();
    for table in tables {
        for (property, filler) in terms.presets(*table)? {
            if given.contains(&property) {
                may_be_given(terms, property, (&filler, overriding))?;
            } else if presets.iter().all(|(other, _)| *other != property) {
                let filled = filled(filler, &mut mints, scope);
                presets.extend(filled.map(|filled| (property, filled)));
            }
        }
    }
    Ok((Fresh { said, presets }, mints))
}

/// What `filler` is of a row that has `mints`, which get what it needs; `None` for
/// what is computed once the rest is there.
fn filled(filler: Filler, mints: &mut Mints, scope: &mut Scope) -> Option<Expr> {
    match filler {
        Filler::Computed => None,
        Filler::Value(value) => Some(value),
        Filler::Mint(mint, _) => {
            let slot = scope.fresh();
            mints.push((slot, mint));
            Some(Expr::Bound(slot))
        }
    }
}

/// Nothing, unless a row may not say itself what `property` is, which it has
/// `filler` for and does not say that it is `overriding`.
fn may_be_given(
    terms: &Terms<'_>,
    property: PropertyId,
    (filler, overriding): (&Filler, Overriding),
) -> Result<(), Refused> {
    match (filler, overriding) {
        (Filler::Mint(_, Giving::Refused), Overriding::Unsaid | Overriding::User)
        | (Filler::Computed, _) => Err(terms.numbered_already(property)),
        (Filler::Mint(..) | Filler::Value(_), _) => Ok(()),
    }
}

/// What `items` of a `SET` write, and the mints for it.
fn sets(
    terms: &mut Terms<'_>,
    items: &[SetPlanItem],
    scope: &mut Scope,
) -> Result<(Vec<(Slot, Rewrite)>, Mints), Refused> {
    let mut all = Vec::new();
    for item in items {
        all.extend(set(terms, item, scope)?);
    }
    let (presets, mints) = presets(terms, &all, scope)?;
    all.extend(presets);
    Ok((all, mints))
}

/// What a vertex that gets a label in `written` has from then on in the
/// columns of the label that have a default, where it has nothing and
/// `written` says nothing of them, with the mints for them.
fn presets(
    terms: &mut Terms<'_>,
    written: &[(Slot, Rewrite)],
    scope: &mut Scope,
) -> Result<(Vec<(Slot, Rewrite)>, Mints), Refused> {
    let mut presets: Vec<(Slot, Rewrite)> = Vec::new();
    let mut mints = Mints::new();
    for (slot, rewrite) in written {
        let Rewrite::Label(label) = rewrite else {
            continue;
        };
        let is_map =
            |(place, other): &(Slot, Rewrite)| place == slot && matches!(other, Rewrite::Map(..));
        let of_label = terms.presets(Rows::Nodes(*label))?;
        if !of_label.is_empty() && written.iter().any(is_map) {
            return Err(Refused::unsupported(
                "SET of a label with columns that have a default, and of a map, at once",
            ));
        }
        for (property, filler) in of_label {
            let says = |(place, other): &(Slot, Rewrite)| place == slot && other.says(property);
            let is_whole = |(place, other): &(Slot, Rewrite)| {
                place == slot && matches!(other, Rewrite::Properties(_))
            };
            if written.iter().any(says) {
                may_be_given(terms, property, (&filler, Overriding::Unsaid))?;
                continue;
            }
            if presets.iter().any(says) {
                continue;
            }
            let Some(preset) = filled(filler, &mut mints, scope) else {
                continue;
            };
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
            presets.push((*slot, Rewrite::Preset(property, value)));
        }
    }
    Ok((presets, mints))
}

/// A map of properties.
enum Fields {
    /// What is under each name, where the query says its names.
    Told(Vec<(PropertyId, Expr)>),
    /// What tells the map.
    Of(Expr),
}

/// The map that `value` is.
fn fields(terms: &mut Terms<'_>, value: &ast::Expr, scope: &mut Scope) -> Result<Fields, Refused> {
    if let ExprKind::RecordLiteral(fields) | ExprKind::RecordConstructor(fields) = &value.kind {
        let fields = fields.iter().map(|(name, field)| {
            let field = terms.expr(field, scope)?;
            Ok((terms.new_property(name)?, field))
        });
        return fields.collect::<Result<_, Refused>>().map(Fields::Told);
    }
    let mut map = terms.expr(value, scope)?;
    // That of a parameter is as good as written out.
    if let Expr::Told(Told::Properties, _, of) = &map
        && matches!(**of, Expr::Given(_) | Expr::Constant(_))
    {
        map = (**of).clone();
    }
    terms.settle(&mut map);
    let Expr::Constant(Value::Record(fields)) = map else {
        return Ok(Fields::Of(map));
    };
    let fields = fields.into_iter();
    let fields = fields.map(|(name, field)| {
        let property = terms.new_property(&name)?;
        Ok((property, Expr::Constant(field)))
    });
    fields.collect::<Result<_, Refused>>().map(Fields::Told)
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
            let rewrites = match (fields(terms, value, scope)?, write) {
                (Fields::Told(fields), PropertyMapWrite::Replace) => {
                    vec![Rewrite::Properties(fields)]
                }
                (Fields::Told(fields), PropertyMapWrite::Merge) => {
                    let fields = fields.into_iter();
                    let property = |(property, field)| Rewrite::Property(property, field);
                    fields.map(property).collect()
                }
                (Fields::Of(map), write) => vec![Rewrite::Map(*write, map, terms.by_field()?)],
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

/// The procedure that makes one vertex of two.
const JOIN: &str = "merge_nodes";

/// The procedure that refuses to go on where it is given something. What adds
/// an edge gives it the path that would become a cycle.
const CLOSE: &str = "refuse_cycle";

/// The name of the procedure that `op` calls, if that is one that changes the
/// graph.
fn called(op: &PlanOp) -> Option<&str> {
    let PlanOp::CallProcedure { name, .. } = op else {
        return None;
    };
    match &**name {
        [name] if [JOIN, CLOSE, BEFORE_INSERT].contains(&&**name) => Some(&**name),
        _ => None,
    }
}

/// Whether `op` is a call of a procedure that changes the graph.
pub(super) fn is_call(op: &PlanOp) -> bool {
    called(op).is_some()
}

/// Adds the steps of `op`, a call that changes the graph, to `steps`.
pub(super) fn call(
    terms: &mut Terms<'_>,
    op: &PlanOp,
    scope: &mut Scope,
    steps: &mut Vec<Step>,
) -> Result<(), Refused> {
    let PlanOp::CallProcedure {
        args,
        yield_columns,
        ..
    } = op
    else {
        return Err(super::refused(op));
    };
    if let (Some(BEFORE_INSERT), [label, row]) = (called(op), &**args) {
        let alias = |one: &YieldColumn| one.alias.clone();
        let gives = yield_columns.as_deref().and_then(<[_]>::first);
        let gives = gives.and_then(alias);
        return react(terms, (label, row, gives), scope, steps);
    }
    if yield_columns.is_some() {
        return Err(super::refused(op));
    }
    let mut place = |of| -> Result<Slot, Refused> {
        let of = terms.expr(of, scope)?;
        if let Expr::Bound(slot) = of {
            return Ok(slot);
        }
        let slot = scope.fresh();
        steps.push(Step::Let(slot, of));
        Ok(slot)
    };
    let change = match (called(op), &**args) {
        (Some(JOIN), [keep, other]) => Change::Join([place(keep)?, place(other)?], None),
        (Some(JOIN), [keep, other, edge]) => {
            Change::Join([place(keep)?, place(other)?], Some(place(edge)?))
        }
        (Some(CLOSE), [path]) => Change::Close(place(path)?),
        _ => return Err(Refused::unsupported("a call with these arguments")),
    };
    steps.push(Step::Change(change, Left::Kept));
    Ok(())
}

/// Adds the steps that have the triggers of the table `label` see the record `row`, which is to be
/// added to it, and bind what they make of it to the variable that it `gives`.
fn react(
    terms: &mut Terms<'_>,
    (label, row, gives): (&ast::Expr, &ast::Expr, Option<Str>),
    scope: &mut Scope,
    steps: &mut Vec<Step>,
) -> Result<(), Refused> {
    let ExprKind::Literal(Value::Text(label)) = &label.kind else {
        return Err(Refused::unsupported("a call with these arguments"));
    };
    let label = terms.new_node_label(label)?;
    let row = terms.expr(row, scope)?;
    let asked = scope.fresh();
    steps.push(Step::Let(asked, row));
    let kept = match gives {
        Some(name) => scope.bind(&name),
        None => scope.fresh(),
    };
    let made = terms.making((asked, kept), label);
    steps.push(Step::Change(Change::React(made), Left::Dropped));
    Ok(())
}

/// Adds the deletion of `variable` to `steps`: to the step before, if that
/// deletes too, for a vertex may go when the last of its edges goes beside
/// it.
fn delete(
    (variable, leaving): (&str, Leaving),
    left: Left,
    scope: &Scope,
    steps: &mut Vec<Step>,
) -> Result<(), Refused> {
    let gone = (place(variable, scope)?, leaving);
    if let Some(Step::Change(Change::Delete(all), _)) = steps.last_mut() {
        all.push(gone);
    } else {
        steps.push(Step::Change(Change::Delete(vec![gone]), left));
    }
    Ok(())
}

/// The place of `variable`.
fn place(variable: &str, scope: &Scope) -> Result<Slot, Refused> {
    let place = scope.slot(variable);
    place.ok_or_else(|| Refused::Unbound(variable.to_owned()))
}
