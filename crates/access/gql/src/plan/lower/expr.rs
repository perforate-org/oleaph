//! From the expressions of a query to those a row is asked.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::iter;
use std::sync::Arc;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql::ast::{
    self, AggregateFunc, CypherFunction, ExprKind, Keyword, ListQuantifier, OrderByClause,
    StringFoldKind, TrimSpec, ValueType, WhenClause,
};
use leaph_gql::dialect::TextShown;
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::{CatalogFunction, PostgresFunction};
use leaph_gql::spelling;
use leaph_gql::spelling::IntervalStyle;
use leaph_gql::types::LabelExpr;
use leaph_gql_eval::cast::eval_cast_expr;
use leaph_gql_eval::construct::Constructor;
use leaph_gql_eval::postgres::SessionZone;
use leaph_gql_planner::plan::{AggregateSpec, TextMatch};
use leaph_sql::Setting;
use leaph_sql::schema::Timing;
use oleaph_data::PropertyId;

use super::names::Scope;
use super::told::{Call, SAID};
use super::turning::turns;
use super::{Refused, Speech, each_step};
use crate::catalog::name::{Name, Path};
use crate::catalog::source::Clause;
use crate::catalog::table::preset::{Giving, Mint};
use crate::catalog::table::{Column, Openness, Rows, Table};
use crate::catalog::{Catalog, Named};
use crate::plan::change::{Left, Made};
use crate::plan::expr::{Expr, Fold, Function, Labels, Order, Property, Told};
use crate::plan::given::{INTERVALS, NOW, USER, ZONE};
use crate::plan::{Repeats, Score, Slot, Step};

/// The parts of an aggregate, whether the planner found it or it stands
/// in an expression.
pub(super) struct Aggregate<'q> {
    function: AggregateFunc,
    value: Option<&'q ast::Expr>,
    fraction: Option<&'q ast::Expr>,
    repeats: Repeats,
    filter: Option<&'q ast::Expr>,
    order: Option<&'q OrderByClause>,
}

impl<'q> From<&'q AggregateSpec> for Aggregate<'q> {
    fn from(spec: &'q AggregateSpec) -> Self {
        Self {
            function: spec.func,
            value: spec.expr.as_ref(),
            fraction: spec.expr2.as_ref(),
            repeats: spec.distinct.into(),
            filter: spec.filter.as_ref(),
            order: spec.order_by.as_ref(),
        }
    }
}

/// Whether `expr` reads one of the properties `among`.
fn reads(expr: &mut Expr, among: &BTreeSet<PropertyId>) -> bool {
    let is_one = |property: &Property| property.number.is_some_and(|one| among.contains(&one));
    if matches!(expr, Expr::Property(_, property) if is_one(property)) {
        return true;
    }
    expr.children().into_iter().any(|child| reads(child, among))
}

/// When a plan hears what the parameters of its query are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hearing {
    /// While it is made: it is for these values.
    Now,
    /// When it is carried out.
    Later,
}

/// What the names in one query stand for: what that takes to know, and
/// what it learns.
pub(super) struct Terms<'q> {
    catalog: &'q Catalog,
    parameters: &'q BTreeMap<String, Value>,
    heard: Hearing,
    /// The parameters whose values were asked for, and those.
    settled: BTreeMap<String, Option<Value>>,
    /// The zone that the clocks are set to, and how intervals are written;
    /// `None` when that is UTC, and as they are at first.
    zone: Option<Arc<SessionZone>>,
    speech: Speech,
    known: BTreeSet<Name>,
    unknown: Vec<String>,
    /// What is to be written and has no number yet.
    unlearned: BTreeSet<Named>,
    /// The names in the maps that the query writes out.
    fields: BTreeSet<String>,
    /// A label that was looked up of a table whose query was not asked yet.
    blank: Option<Name>,
    /// The functions of the system whose answers are not given.
    calls: Vec<Call>,
    /// The rows that triggers see before something else does.
    made: Vec<Made>,
}

/// Adds the names in the maps in `value` to `names`.
fn fields_in(value: &Value, names: &mut BTreeSet<String>) {
    if let Value::List(entries) = value {
        for entry in entries {
            fields_in(entry, names);
        }
    } else if let Value::Record(fields) = value {
        for (name, field) in fields {
            let _new = names.insert(name.clone());
            fields_in(field, names);
        }
    }
}

/// The zone that `parameters` set the clocks to, and how intervals are written
/// there; `None` where both are as for one who sets nothing.
fn zone_of(parameters: &BTreeMap<String, Value>) -> Result<Option<SessionZone>, Refused> {
    let said = |name| {
        parameters.get(name).map(|said| {
            if let Value::Text(said) = said {
                said.as_str()
            } else {
                ""
            }
        })
    };
    let zone = said(ZONE).map_or_else(|| Some(SessionZone::default()), SessionZone::named);
    let zone = zone.ok_or_else(|| Refused::unsupported("a time zone of this name"))?;
    let style =
        said(INTERVALS).map_or_else(|| Some(IntervalStyle::default()), IntervalStyle::named);
    let style = style.ok_or_else(|| Refused::unsupported("a style of intervals of this name"))?;
    Ok(Some(zone.writing(style)).filter(|zone| !zone.is_usual()))
}

impl<'q> Terms<'q> {
    /// Terms of a query with `parameters`, its names read in `catalog`.
    pub(super) fn new(
        catalog: &'q Catalog,
        parameters: &'q BTreeMap<String, Value>,
    ) -> Result<Self, Refused> {
        let zone = zone_of(parameters)?;
        Ok(Self {
            catalog,
            parameters,
            heard: Hearing::Now,
            settled: [ZONE, INTERVALS]
                .map(|name| (name.to_owned(), parameters.get(name).cloned()))
                .into(),
            zone: zone.map(Arc::new),
            speech: Speech::Gql,
            known: BTreeSet::new(),
            unknown: Vec::new(),
            unlearned: BTreeSet::new(),
            fields: BTreeSet::new(),
            blank: None,
            calls: Vec::new(),
            made: Vec::new(),
        })
    }

    /// These, whose parameters are `heard` then.
    pub(super) fn heard(self, heard: Hearing) -> Self {
        Self { heard, ..self }
    }

    /// Has `expr` hold the values of the parameters in it, for whatever is planned by
    /// them.
    pub(super) fn settle(&mut self, expr: &mut Expr) {
        if let Expr::Given(name) = expr {
            if let Some(value) = self.parameters.get(&**name).cloned() {
                self.go_by(name);
                *expr = Expr::Constant(value);
            }
            return;
        }
        for child in expr.children() {
            self.settle(child);
        }
    }

    /// Has what `steps` compare hold the values of the parameters in it where that
    /// is to say whether the condition of an index is met: that is known of values
    /// alone.
    pub(super) fn settle_conditions(&mut self, steps: &mut [Step]) {
        let mut read = BTreeSet::new();
        for (_, index) in self.catalog.every_index() {
            let _told = index.among(|condition| read.extend(condition.properties()));
        }
        if read.is_empty() {
            return;
        }
        each_step(steps, &mut |step| {
            if let Step::Filter(all) = step {
                self.settle_compared(all.iter_mut().collect(), &read);
            }
        });
    }

    /// Settles all that one of `exprs` compares with one of the properties `read`.
    fn settle_compared(&mut self, exprs: Vec<&mut Expr>, read: &BTreeSet<PropertyId>) {
        for expr in exprs {
            let compares = matches!(expr, Expr::Apply(function, _)
                if matches!(function.in_gql(), Function::Compare(_) | Function::In));
            if !compares {
                self.settle_compared(expr.children(), read);
            } else if reads(expr, read) {
                self.settle(expr);
            }
        }
    }

    /// `expr`, a function of values or a `CAST`, by the clocks of whoever asks.
    fn local(&self, expr: Expr) -> Expr {
        match &self.zone {
            Some(zone) => Expr::Local(Arc::clone(zone), Box::new(expr)),
            None => expr,
        }
    }

    /// What becomes of a row for which a trigger has a change not be done, as
    /// the query is written.
    pub(super) const fn left(&self) -> Left {
        match self.speech {
            Speech::Gql | Speech::Cypher => Left::Kept,
            Speech::Sql | Speech::System => Left::Dropped,
        }
    }

    /// The same, of a query in `speech`.
    pub(super) fn speaking(self, speech: Speech) -> Self {
        Self { speech, ..self }
    }

    /// The functions of the system whose answers are not given.
    pub(super) fn into_calls(self) -> Vec<Call> {
        self.calls
    }

    /// What `function` says of `arguments`, as was given; anything at all if it
    /// was not: the query is refused then.
    fn said(
        &mut self,
        function: CatalogFunction,
        mut arguments: Vec<Expr>,
    ) -> Result<Expr, Refused> {
        for argument in &mut arguments {
            self.settle(argument);
        }
        self.go_by(SAID);
        let call = Call::new(function, &arguments)?;
        let said = call.said(self.parameters).cloned();
        if said.is_none() && !self.calls.contains(&call) {
            self.calls.push(call);
        }
        Ok(Expr::Constant(said.unwrap_or(Value::Null)))
    }

    /// The catalog that names are read in.
    pub(super) const fn catalog(&self) -> &'q Catalog {
        self.catalog
    }

    /// The names that the catalog has a number for, those that it has none
    /// for, and the parameters whose values anything went by, with those.
    pub(super) fn into_parts(
        self,
    ) -> (BTreeSet<Name>, Vec<String>, BTreeMap<String, Option<Value>>) {
        (self.known, self.unknown, self.settled)
    }

    /// Notes that `name` was looked up, and what for if the catalog has a
    /// number for it.
    fn note<T>(&mut self, name: &str, number: impl Fn(&Name) -> Option<T>) -> Option<T> {
        let known = Name::new(name).ok();
        let found = known.as_ref().and_then(number);
        if found.is_some() {
            self.known.extend(known);
        } else {
            self.unknown.push(name.to_owned());
        }
        found
    }

    /// Notes that rows may be found by the label `label`.
    fn found_by(&mut self, label: Option<NodeLabel>) {
        let rows = label.map(Rows::Nodes);
        let blank = rows.filter(|of| {
            let table = self.catalog.table(*of);
            table.is_some_and(|table| table.openness() == Openness::Blank)
        });
        let blank = blank.map(|of| self.catalog.called(of));
        self.blank = self.blank.take().or(blank);
    }

    /// Nothing, if everything to be written has a number, every function of the system
    /// has its answer, and every table that is read has its rows.
    pub(super) fn learned(&mut self) -> Result<(), Refused> {
        if let Some(blank) = self.blank.take() {
            return Err(Refused::Blank(blank));
        }
        if let Some(call) = self.calls.first() {
            let (function, _) = call.parts();
            let name = function.name();
            return Err(Refused::unsupported(format!("{name} beside a graph")));
        }
        let unlearned = std::mem::take(&mut self.unlearned);
        if unlearned.is_empty() {
            Ok(())
        } else {
            Err(Refused::Unlearned(unlearned.into_iter().collect()))
        }
    }

    /// The number of `name`, which is to be written, or any at all if it
    /// has none yet: the query is refused then, once all such are known.
    fn numbered(
        &mut self,
        name: &str,
        number: impl Fn(&Catalog, &Name) -> Option<u16>,
        named: impl Fn(Name) -> Named,
    ) -> Result<u16, Refused> {
        let known = Name::new(name).map_err(|_| Refused::unsupported("a name of this length"))?;
        let found = number(self.catalog, &known);
        let _new = match found {
            Some(_) => self.known.insert(known),
            None => self.unlearned.insert(named(known)),
        };
        Ok(found.unwrap_or_default())
    }

    /// The label `name` for a node.
    pub(super) fn new_node_label(&mut self, name: &str) -> Result<NodeLabel, Refused> {
        let number = |catalog: &Catalog, known: &Name| catalog.node_label(known).map(NodeLabel::id);
        let number = self.numbered(name, number, Named::NodeLabel)?;
        Ok(NodeLabel::new(number))
    }

    /// The label `name` for an edge.
    pub(super) fn new_edge_label(&mut self, name: &str) -> Result<EdgeLabel, Refused> {
        let number = |catalog: &Catalog, known: &Name| catalog.edge_label(known).map(EdgeLabel::id);
        let number = self.numbered(name, number, Named::EdgeLabel)?;
        Ok(EdgeLabel::new(number))
    }

    /// The property `name`, to be written.
    pub(super) fn new_property(&mut self, name: &str) -> Result<PropertyId, Refused> {
        let number = |catalog: &Catalog, known: &Name| catalog.property(known).map(PropertyId::get);
        let number = self.numbered(name, number, Named::Property)?;
        Ok(PropertyId::new(number))
    }

    /// The names that properties go by, and those in the maps of the query and of its parameters:
    /// one that it computes goes by these, and what is set to it has to have numbers by then.
    pub(super) fn by_field(&mut self) -> Result<Arc<Catalog>, Refused> {
        let mut fields = self.fields.clone();
        for (parameter, value) in self.parameters {
            fields_in(value, &mut fields);
            // Another of its kind may have other names.
            if matches!(value, Value::List(_) | Value::Record(_)) {
                self.go_by(parameter);
            }
        }
        for field in fields {
            let _number = self.new_property(&field)?;
        }
        let properties = self.catalog.properties();
        let names: BTreeSet<_> = properties.map(|(_, name)| name.clone()).collect();
        let by = Arc::new(self.catalog.only(&names));
        self.known.extend(names);
        Ok(by)
    }

    /// The parameter `name`.
    fn parameter(&mut self, name: &str) -> Result<Expr, Refused> {
        let value = self.given(name)?;
        let is_as_given = matches!(value, Cow::Borrowed(_));
        if self.heard == Hearing::Later && is_as_given {
            return Ok(Expr::Given(Arc::from(name)));
        }
        let value = value.into_owned();
        self.go_by(name);
        Ok(Expr::Constant(value))
    }

    /// Notes that this is for the value of the parameter `name` alone.
    fn go_by(&mut self, name: &str) {
        // One that is made while they are known is for no others anyway.
        if self.heard == Hearing::Later {
            let value = self.parameters.get(name).cloned();
            let _known = self.settled.insert(name.to_owned(), value);
        }
    }

    /// What the parameter `name` was given.
    fn given(&self, name: &str) -> Result<Cow<'q, Value>, Refused> {
        let given = self.parameters.get(name);
        if given.is_none() && name == Setting::Search.parameter() {
            // Whoever sets none is answered as by a PostgreSQL that is set to nothing.
            return Ok(Cow::Owned(Value::Text("english".to_owned())));
        }
        let given = given.ok_or_else(|| Refused::Parameter(name.to_owned()))?;
        let told = |schema: &Name| Value::Text(schema.to_string());
        let Value::Text(path) = given else {
            return Ok(Cow::Borrowed(given));
        };
        // Which schemas there are is for the catalog to say.
        let path = Path::of(path);
        let mut schemas = self.catalog.searched(&path).map(told);
        Ok(if name == Setting::Schema.parameter() {
            Cow::Owned(schemas.next().unwrap_or(Value::Null))
        } else if name == Setting::Schemas.parameter() {
            Cow::Owned(Value::List(schemas.collect()))
        } else {
            Cow::Borrowed(given)
        })
    }

    /// What time it is, as a `target`.
    fn now(&mut self, target: &ValueType) -> Result<Expr, Refused> {
        let now = self.given(NOW)?.into_owned();
        self.go_by(NOW);
        let now = self.zone.as_ref().map_or_else(
            || eval_cast_expr(now.clone(), target),
            |zone| zone.cast(now.clone(), target),
        );
        now.map(Expr::Constant)
            .map_err(|_| Refused::unsupported("a time that is none"))
    }

    /// The row of the vertices with `label` that is in the place `asked` and, once their
    /// triggers saw it, in the place `kept`.
    pub(super) fn making(&mut self, (asked, kept): (Slot, Slot), label: NodeLabel) -> Made {
        let table = self.catalog.table(Rows::Nodes(label));
        let columns = table.into_iter().flat_map(Table::columns);
        let columns = columns.map(Column::property).filter_map(|column| {
            let name = self.catalog.property_name(column)?;
            Some((name.to_string(), column))
        });
        let made = Made {
            asked,
            kept,
            label,
            columns: columns.collect(),
        };
        self.made.push(made.clone());
        made
    }

    /// What triggers made already of a row that says `properties`: each is then read of that.
    pub(super) fn made(&self, properties: &[(PropertyId, Expr)]) -> Option<Made> {
        let (_, Expr::Property(of, _)) = properties.first()? else {
            return None;
        };
        let Expr::Bound(slot) = **of else {
            return None;
        };
        self.made.iter().find(|made| made.kept == slot).cloned()
    }

    /// Whether the table of `rows` has triggers that may leave a row out.
    pub(super) fn has_triggers(&self, rows: Rows) -> bool {
        let table = self.catalog.table(rows);
        let mut triggers = table.into_iter().flat_map(Table::triggers);
        triggers.any(|trigger| trigger.timing() == Timing::Before)
    }

    /// The columns of the table of `rows` that have a default, with it.
    pub(super) fn presets(&mut self, rows: Rows) -> Result<Vec<(PropertyId, Filler)>, Refused> {
        let table = self.catalog.table(rows);
        let columns = table.into_iter().flat_map(Table::columns);
        let mut presets = Vec::new();
        for column in columns {
            let filler = match (column.mint(rows), column.preset()) {
                (Some(mint), _) => Filler::Mint(mint, column.giving()),
                (None, Some(value)) => Filler::Value(self.preset(value)?),
                (None, None) if column.computed().is_some() => Filler::Computed,
                (None, None) => continue,
            };
            presets.push((column.property(), filler));
        }
        Ok(presets)
    }

    /// As [`preset`], heard when these are.
    fn preset(&mut self, value: &ast::Expr) -> Result<Expr, Refused> {
        let (preset, settled) = preset_by(value, self.catalog, (self.parameters, self.heard))?;
        self.settled.extend(settled);
        Ok(preset)
    }

    /// The refusal of a value for `property`, which numbers rows itself, or is
    /// computed.
    pub(super) fn numbered_already(&self, property: PropertyId) -> Refused {
        let name = self.catalog.property_name(property);
        Refused::Given(name.map(ToString::to_string).unwrap_or_default())
    }

    /// The label `name` of nodes, if the catalog has a number for it.
    pub(super) fn known_node_label(&mut self, name: &str) -> Option<NodeLabel> {
        let catalog = self.catalog;
        let label = self.note(name, |known| catalog.node_label(known));
        self.found_by(label);
        label
    }

    /// The property `name`, if the catalog has a number for it.
    pub(super) fn known_property(&mut self, name: &str) -> Option<PropertyId> {
        let catalog = self.catalog;
        self.note(name, |known| catalog.property(known))
    }

    /// What wants the label `name`.
    pub(super) fn label(&mut self, name: &str) -> Labels {
        let catalog = self.catalog;
        let labels = self.note(name, |known| {
            let labels = (catalog.node_label(known), catalog.edge_label(known));
            (labels != (None, None)).then_some(labels)
        });
        self.found_by(labels.and_then(|(label, _)| label));
        let (node, edge) = labels.unwrap_or_default();
        Labels::Is(node, edge)
    }

    /// What wants the labels `labels`.
    pub(super) fn labels(&mut self, labels: &LabelExpr) -> Labels {
        match labels {
            LabelExpr::Name(name) => self.label(name),
            LabelExpr::Wildcard => Labels::Any,
            LabelExpr::And(one, other) => {
                Labels::Both(Box::new([self.labels(one), self.labels(other)]))
            }
            LabelExpr::Or(one, other) => {
                Labels::One(Box::new([self.labels(one), self.labels(other)]))
            }
            LabelExpr::Not(not) => Labels::Not(Box::new(self.labels(not))),
        }
    }

    /// Each of `exprs`, of a row of `scope`.
    pub(super) fn exprs(
        &mut self,
        exprs: &[ast::Expr],
        scope: &mut Scope,
    ) -> Result<Vec<Expr>, Refused> {
        exprs.iter().map(|expr| self.expr(expr, scope)).collect()
    }

    /// What is made of the rows of a group by `aggregate`.
    pub(super) fn fold(
        &mut self,
        aggregate: &Aggregate<'_>,
        scope: &mut Scope,
    ) -> Result<Fold, Refused> {
        let order = aggregate.order.map(|clause| self.order(clause, scope));
        let mut operand =
            |expr: Option<&ast::Expr>| expr.map(|expr| self.expr(expr, scope)).transpose();
        let value = operand(aggregate.value)?;
        let fraction = operand(aggregate.fraction)?;
        let filter = operand(aggregate.filter)?;
        Ok(Fold {
            function: aggregate.function,
            value,
            fraction,
            repeats: aggregate.repeats,
            filter,
            order: order.transpose()?.unwrap_or_default(),
        })
    }

    /// The keys of `clause`.
    pub(super) fn order(
        &mut self,
        clause: &OrderByClause,
        scope: &mut Scope,
    ) -> Result<Vec<(Expr, Order)>, Refused> {
        let keys = clause.items.iter();
        keys.map(|item| Ok((self.expr(&item.expr, scope)?, Order::from(item))))
            .collect()
    }

    /// `expr` of a row of `scope`.
    ///
    /// Expressions nest as deep as a statement may, so this keeps next to
    /// nothing of its own on the stack: each kind that has more to it is
    /// a function by itself.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the kinds of expression not named are refused"
    )]
    pub(super) fn expr(&mut self, expr: &ast::Expr, scope: &mut Scope) -> Result<Expr, Refused> {
        match &expr.kind {
            ExprKind::Paren(inner) => self.expr(inner, scope),
            ExprKind::PropertyAccess { expr: of, property } => self.property(of, property, scope),
            ExprKind::PropertyExists { expr: of, property } => {
                self.property(of, property, scope).map(is_there)
            }
            ExprKind::IsNotNull(of) => self.expr(of, scope).map(is_there),
            ExprKind::And(left, right) => self.pair(left, right, scope).map(Expr::And),
            ExprKind::Or(left, right) => self.pair(left, right, scope).map(Expr::Or),
            ExprKind::Cast { expr: of, target } => self.cast(of, target, scope),
            ExprKind::ListSlice { list, from, to } => self.slice(list, (from, to), scope),
            ExprKind::Coalesce(of) => self.exprs(of, scope).map(Expr::Coalesce),
            ExprKind::CaseSimple {
                operand,
                when_clauses,
                else_clause,
            } => self.simple_case(operand, (when_clauses, else_clause.as_deref()), scope),
            ExprKind::CaseSearched {
                when_clauses,
                else_clause,
            } => self.case((when_clauses, else_clause.as_deref()), |is| is, scope),
            ExprKind::RecordLiteral(fields) | ExprKind::RecordConstructor(fields) => {
                self.record(fields, scope)
            }
            ExprKind::ListPredicate {
                quantifier,
                variable,
                list,
                predicate,
            } => self.each(*quantifier, (variable, list), predicate, scope),
            ExprKind::ListComprehension {
                variable,
                list,
                filter,
                project,
            } => self.every((variable, list), [filter, project], scope),
            ExprKind::Reduce {
                accumulator,
                init,
                variable,
                list,
                step,
            } => self.reduced((accumulator, init), (variable, list), step, scope),
            ExprKind::Iterate {
                variable,
                init,
                condition,
                step,
            } => self.iterated((variable, init), [condition, step], scope),
            ExprKind::LetIn { bindings, expr: of } => self.let_in(bindings, of, scope),
            ExprKind::Aggregate { .. } => self.aggregate(expr, scope),
            ExprKind::IsLabeled { .. }
            | ExprKind::IsTruth { .. }
            | ExprKind::IsSourceOf { .. }
            | ExprKind::IsDestOf { .. }
            | ExprKind::InList { .. }
            | ExprKind::StringPredicate { .. }
            | ExprKind::IsNormalized { .. }
            | ExprKind::IsDirected { .. } => self.test(&expr.kind, scope),
            kind => match (called(kind), kind) {
                (_, kind) if let Some((what, of)) = told(kind) => self.told(what, of, scope),
                (_, ExprKind::ListIndex { list, index }) if self.is_by_name(list, index) => {
                    self.entry(list, index, scope)
                }
                (Some((function, arguments)), _) => self.apply(function, arguments, scope),
                (None, ExprKind::FunctionCall { name, args, .. })
                    if TextMatch::of_function(name) == Some(TextMatch::Terms) =>
                {
                    self.score(args, scope)
                }
                (None, _) => self.leaf(kind, scope),
            },
        }
    }

    /// `of` as a `target`.
    fn cast(
        &mut self,
        of: &ast::Expr,
        target: &ValueType,
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let of = self.expr(of, scope)?;
        let target = match (&of, self.speech) {
            (Expr::Constant(value), Speech::Sql | Speech::System) => {
                spelling::as_deep(target, value)
            }
            // It is a plan for values as deep as this one alone.
            (Expr::Given(name), Speech::Sql | Speech::System) => {
                spelling::as_deep(target, &*self.given(name)?)
            }
            (_, Speech::Gql | Speech::Cypher | Speech::Sql | Speech::System) => target.clone(),
        };
        Ok(self.local(Expr::Cast(Box::new(of), target)))
    }

    /// The entry of `of` that is called `name`.
    fn entry(
        &mut self,
        of: &ast::Expr,
        name: &ast::Expr,
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let whole = self.told(Told::Whole, of, scope)?;
        let name = self.expr(name, scope)?;
        Ok(Expr::Apply(Function::Entry, vec![whole, name]))
    }

    /// The entries of `list` from the first to before the second of `ends`, or
    /// to its own ends.
    fn slice(
        &mut self,
        list: &ast::Expr,
        (from, to): (&Option<Box<ast::Expr>>, &Option<Box<ast::Expr>>),
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let list = self.expr(list, scope)?;
        let mut end = |end: &Option<Box<ast::Expr>>, own: i64| {
            let own = || Ok(Expr::Constant(Value::Int64(own)));
            end.as_deref().map_or_else(own, |end| self.expr(end, scope))
        };
        let ends = [end(from, 0)?, end(to, i64::MAX)?];
        let of = iter::once(list).chain(ends).collect();
        Ok(Expr::Apply(Function::Slice, of))
    }

    /// How well a text goes with some words, `arguments` being the two.
    fn score(&mut self, arguments: &[ast::Expr], scope: &mut Scope) -> Result<Expr, Refused> {
        let [text, words] = arguments else {
            return Err(Refused::unsupported("TEXT_SCORE of other than two values"));
        };
        let mut text = text;
        while let ExprKind::Paren(inner) = &text.kind {
            text = inner;
        }
        let ExprKind::PropertyAccess { expr: of, property } = &text.kind else {
            return Err(Refused::unsupported("TEXT_SCORE of what is no property"));
        };
        let of = self.expr(of, scope)?;
        let words = self.expr(words, scope)?;
        let known = self.known_property(property).into_iter();
        let indexes = known.flat_map(|known| self.catalog.worded(known));
        let indexes: Arc<[_]> = indexes.collect();
        if indexes.is_empty() {
            let without = "TEXT_SCORE of a property that has no index of its words";
            return Err(Refused::unsupported(without));
        }
        let slot = scope.scored(|slot| Score {
            slot,
            of: of.clone(),
            words: words.clone(),
            indexes: Arc::clone(&indexes),
        });
        Ok(Expr::Bound(slot))
    }

    /// `kind`, which has no expression within.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the kinds of expression not named are refused"
    )]
    fn leaf(&mut self, kind: &ExprKind, scope: &Scope) -> Result<Expr, Refused> {
        match kind {
            ExprKind::Literal(value) => Ok(Expr::Constant(value.clone())),
            ExprKind::Parameter(name) => self.parameter(name.trim_start_matches('$')),
            ExprKind::Variable(name) => {
                let slot = scope.slot(name).map(Expr::Bound);
                slot.ok_or_else(|| Refused::Unbound(name.clone()))
            }
            ExprKind::SessionUser => self.parameter(USER),
            ExprKind::CurrentTimestamp => self.parameter(NOW),
            ExprKind::CurrentLocalTimestamp => self.now(&ValueType::Timestamp),
            ExprKind::CurrentDate => self.now(&ValueType::Date),
            ExprKind::CurrentTime => self.now(&ValueType::ZonedTime {
                keyword: Keyword::new("ZONED TIME"),
                precision: None,
            }),
            ExprKind::CurrentLocalTime => self.now(&ValueType::LocalTime {
                keyword: Keyword::new("LOCAL TIME"),
                precision: None,
            }),
            other => {
                present(other).map_or_else(|| Err(refused(other)), |now| self.leaf(&now, scope))
            }
        }
    }

    /// `left` and `right`.
    fn pair(
        &mut self,
        left: &ast::Expr,
        right: &ast::Expr,
        scope: &mut Scope,
    ) -> Result<Box<[Expr; 2]>, Refused> {
        Ok(Box::new([
            self.expr(left, scope)?,
            self.expr(right, scope)?,
        ]))
    }

    /// The record of `fields`.
    fn record(
        &mut self,
        fields: &[(String, ast::Expr)],
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let mut record = Vec::with_capacity(fields.len());
        for (name, value) in fields {
            let _new = self.fields.insert(name.clone());
            record.push((name.clone(), self.expr(value, scope)?));
        }
        Ok(Expr::Record(record))
    }

    /// Of how many entries of `list` it is to be true that `holds`, where
    /// `variable` is the entry.
    fn each(
        &mut self,
        quantifier: ListQuantifier,
        (variable, list): (&str, &ast::Expr),
        holds: &ast::Expr,
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let list = self.expr(list, scope)?;
        let mut within = scope.within();
        let slot = within.bind(variable);
        let holds = self.expr(holds, &mut within)?;
        within.owes_none("a test of each entry of a list")?;
        Ok(Expr::Each(quantifier, slot, Box::new([list, holds])))
    }

    /// The list of what `project`, or else the entry itself, is for each entry of `list` of which
    /// `filter`, if there is one, is true, where `variable` is the entry.
    fn every(
        &mut self,
        (variable, list): (&str, &ast::Expr),
        [filter, project]: [&Option<Box<ast::Expr>>; 2],
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let list = self.expr(list, scope)?;
        let mut within = scope.within();
        let slot = within.bind(variable);
        let mut part = |part: &Option<Box<ast::Expr>>, own| {
            let part = part.as_deref();
            part.map_or_else(|| Ok(own), |part| self.expr(part, &mut within))
        };
        let holds = part(filter, Expr::Constant(Value::Bool(true)))?;
        let made = part(project, Expr::Bound(slot))?;
        within.owes_none("a list made of another")?;
        Ok(Expr::Every(slot, Box::new([list, holds, made])))
    }

    /// What `step` comes to, entry after entry of `list`, where `variable` is the entry and
    /// `before` what it came to before, at first `first`.
    fn reduced(
        &mut self,
        (before, first): (&str, &ast::Expr),
        (variable, list): (&str, &ast::Expr),
        step: &ast::Expr,
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let (first, list) = (self.expr(first, scope)?, self.expr(list, scope)?);
        let mut within = scope.within();
        let slots = [within.bind(before), within.bind(variable)];
        let step = self.expr(step, &mut within)?;
        within.owes_none("reduce")?;
        Ok(Expr::Reduced(slots, Box::new([first, list, step])))
    }

    /// What `step` comes to, turn after turn while `condition` is true, where `before` is what it
    /// came to before, at first `first`.
    fn iterated(
        &mut self,
        (before, first): (&str, &ast::Expr),
        [condition, step]: [&ast::Expr; 2],
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let first = self.expr(first, scope)?;
        let mut within = scope.within();
        let whole = within.bind(before);
        let fields = if let Expr::Record(fields) = &first {
            fields.iter().map(|_| within.fresh()).collect()
        } else {
            Vec::new()
        };
        let goes_on = self.expr(condition, &mut within)?;
        let step = self.expr(step, &mut within)?;
        within.owes_none("iterate")?;
        let made = turns((whole, fields), first, [goes_on, step]);
        Ok(Expr::Iterated(Box::new(made)))
    }

    /// `what` of `of`, by the names that the catalog has for it now.
    fn told(&mut self, what: Told, of: &ast::Expr, scope: &mut Scope) -> Result<Expr, Refused> {
        let of = self.expr(of, scope)?;
        let catalog = self.catalog;
        let names: BTreeSet<Name> = match what {
            Told::Labels | Told::Label => {
                let nodes = catalog.node_labels().map(|(_, name)| name);
                let edges = catalog.edge_labels().map(|(_, name)| name);
                nodes.chain(edges).cloned().collect()
            }
            Told::Keys | Told::Properties | Told::Whole => {
                catalog.properties().map(|(_, name)| name.clone()).collect()
            }
        };
        let by = Arc::new(catalog.only(&names));
        self.known.extend(names);
        Ok(Expr::Told(what, by, Box::new(of)))
    }

    /// Whether the entry of `of` at `index` may be a property that Cypher has the name of computed:
    /// a part of the graph has a variable, and an entry by its number a number.
    fn is_by_name(&self, of: &ast::Expr, index: &ast::Expr) -> bool {
        self.speech == Speech::Cypher
            && matches!(of.kind, ExprKind::Variable(_))
            && !matches!(&index.kind, ExprKind::Literal(at) if at.is_numeric())
    }

    /// A `CASE` whose conditions are values that `operand` may be.
    fn simple_case(
        &mut self,
        operand: &ast::Expr,
        clauses: (&[WhenClause], Option<&ast::Expr>),
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let operand = self.expr(operand, scope)?;
        let is = |value| Expr::Apply(Function::Matches, vec![operand.clone(), value]);
        self.case(clauses, is, scope)
    }

    /// `function` of `arguments`.
    fn apply(
        &mut self,
        function: Function,
        arguments: Vec<&ast::Expr>,
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        // By hand, since a chain of iterators takes most of the stack that an
        // expression in an expression does.
        let mut values = Vec::with_capacity(arguments.len());
        for argument in arguments {
            values.push(self.expr(argument, scope)?);
        }
        if let (Function::System(function), Speech::Sql) = (function, self.speech) {
            return self.said(function, values);
        }
        if let (Function::Cypher(function), 1) = (function, values.len())
            && begins(function)
        {
            values.push(self.parameter(NOW)?);
        }
        let function = match self.speech {
            Speech::Cypher => function.in_cypher(),
            Speech::Gql | Speech::Sql | Speech::System => function,
        };
        let made = Expr::Apply(function, values);
        let is_by_clocks = matches!(
            function,
            Function::Json(_) | Function::Postgres(_) | Function::Binary(_)
        );
        // What is attempted goes by them itself.
        let is_attempt = function == Function::Postgres(PostgresFunction::Attempt);
        Ok(if is_by_clocks && !is_attempt {
            self.local(made)
        } else {
            made
        })
    }

    /// The `property` of `of`.
    fn property(
        &mut self,
        of: &ast::Expr,
        property: &str,
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let of = self.expr(of, scope)?;
        let number = self.known_property(property);
        let property = Property {
            name: property.into(),
            number,
        };
        Ok(Expr::Property(Box::new(of), property))
    }

    /// A `CASE` whose conditions `is` makes of what its clauses say.
    fn case(
        &mut self,
        (clauses, otherwise): (&[WhenClause], Option<&ast::Expr>),
        is: impl Fn(Expr) -> Expr,
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let mut cases = Vec::with_capacity(clauses.len());
        for clause in clauses {
            let condition = is(self.expr(&clause.condition, scope)?);
            cases.push((condition, self.expr(&clause.result, scope)?));
        }
        let otherwise = match otherwise {
            Some(expr) => self.expr(expr, scope)?,
            None => Expr::Constant(Value::Null),
        };
        Ok(Expr::Case(cases, Box::new(otherwise)))
    }

    /// `of`, where the variables of `bindings` are what they say.
    fn let_in(
        &mut self,
        bindings: &[ast::LetBinding],
        of: &ast::Expr,
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let Some((binding, rest)) = bindings.split_first() else {
            return self.expr(of, scope);
        };
        let value = self.expr(&binding.value, scope)?;
        let mut within = scope.within();
        let slot = within.bind(&binding.variable);
        let body = self.let_in(rest, of, &mut within)?;
        within.owes_none("LET")?;
        Ok(Expr::Let(slot, Box::new([value, body])))
    }

    /// What `kind` is when it is a test that can be asked the other way
    /// round, `IS NOT` for `IS`.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the other expressions are no such tests"
    )]
    fn test(&mut self, kind: &ExprKind, scope: &mut Scope) -> Result<Expr, Refused> {
        use Function as F;
        let (function, of, negated) = match kind {
            ExprKind::IsLabeled {
                expr: of,
                label,
                negated,
            } => {
                let is = self.labeled(of, label, scope)?;
                return Ok(if *negated { not(is) } else { is });
            }
            ExprKind::IsTruth {
                expr: of,
                value,
                negated,
            } => (F::IsTruth(*value), vec![&**of], negated),
            ExprKind::IsSourceOf {
                node,
                edge,
                negated,
            } => (F::IsSource, vec![&**node, edge], negated),
            ExprKind::IsDestOf {
                node,
                edge,
                negated,
            } => (F::IsDestination, vec![&**node, edge], negated),
            ExprKind::InList {
                expr: of,
                list,
                negated,
            } => (F::In, iter::once(&**of).chain(list).collect(), negated),
            ExprKind::StringPredicate {
                expr: of,
                kind,
                pattern,
                negated,
                escape,
            } => {
                let all = [&**of, pattern].into_iter().chain(escape.as_deref());
                (F::IsLike(*kind), all.collect(), negated)
            }
            ExprKind::IsNormalized {
                expr: of,
                form,
                negated,
            } => (F::IsNormalized(*form), vec![&**of], negated),
            ExprKind::IsDirected { expr: of, negated } => (F::IsDirected, vec![&**of], negated),
            other => return Err(refused(other)),
        };
        let is = self.apply(function, of, scope)?;
        Ok(if *negated { not(is) } else { is })
    }

    /// Whether `of` has the `label`.
    fn labeled(
        &mut self,
        of: &ast::Expr,
        label: &LabelExpr,
        scope: &mut Scope,
    ) -> Result<Expr, Refused> {
        let of = self.expr(of, scope)?;
        Ok(Expr::Labeled(Box::new(of), self.labels(label)))
    }

    /// What the aggregate `expr` made of the group that the row stands for.
    fn aggregate(&mut self, expr: &ast::Expr, scope: &mut Scope) -> Result<Expr, Refused> {
        let fold = self.folded(expr, scope)?;
        scope
            .folded(fold)
            .map(Expr::Bound)
            .ok_or_else(|| Refused::unsupported("an aggregate outside a result"))
    }

    /// What is made of rows of `scope` by the aggregate `expr`.
    pub(super) fn folded(&mut self, expr: &ast::Expr, scope: &mut Scope) -> Result<Fold, Refused> {
        let ExprKind::Aggregate {
            func,
            expr: value,
            expr2,
            distinct,
            order_by,
            filter,
        } = &expr.kind
        else {
            return Err(refused(&expr.kind));
        };
        let aggregate = Aggregate {
            function: *func,
            value: value.as_deref(),
            fraction: expr2.as_deref(),
            repeats: (*distinct).into(),
            filter: filter.as_deref(),
            order: order_by.as_ref(),
        };
        // An aggregate of an aggregate stands for no group.
        let mut within = scope.folding();
        let fold = self.fold(&aggregate, &mut within)?;
        scope.leave(within);
        Ok(fold)
    }
}

/// What a row is to have in a column that it says nothing of.
#[derive(Debug)]
pub(crate) enum Filler {
    /// What this is.
    Value(Expr),
    /// What is made for the row, whether or not it may say another.
    Mint(Mint, Giving),
    /// What is computed of what else the row has: it may say nothing of it.
    Computed,
}

impl Filler {
    /// What makes it, if it is made for the row.
    pub(crate) const fn mint(&self) -> Option<Mint> {
        match self {
            Self::Value(_) | Self::Computed => None,
            Self::Mint(mint, _) => Some(*mint),
        }
    }

    /// Whether it is the number of a column that is an identity, as SQL has it.
    pub(super) const fn is_identity(&self) -> bool {
        matches!(self, Self::Mint(_, Giving::Identity | Giving::Refused))
    }
}

/// The defaults of the columns in `catalog` that whoever goes by `seen`, what
/// they see of it, knows nothing of.
pub(crate) fn unseen_presets(
    (catalog, seen): (&Catalog, &Catalog),
    parameters: &BTreeMap<String, Value>,
) -> Result<BTreeMap<Rows, Vec<(PropertyId, Filler)>>, Refused> {
    let mut terms = Terms::new(catalog, parameters)?;
    let mut unseen = BTreeMap::new();
    for (rows, _) in catalog.tables().iter() {
        let is_seen = |property| {
            let column = seen.table(rows).and_then(|table| table.column(property));
            column.is_some_and(|column| column.filling().is_some())
        };
        let mut presets = terms.presets(rows)?;
        presets.retain(|(property, _)| !is_seen(*property));
        if !presets.is_empty() {
            let _none = unseen.insert(rows, presets);
        }
    }
    Ok(unseen)
}

/// What `preset`, the default of a column, is for any row, by the names in
/// `catalog`. It may ask what of `parameters` is not the query's, and who asks is
/// nobody if they do not say.
pub(crate) fn preset(
    preset: &ast::Expr,
    catalog: &Catalog,
    parameters: &BTreeMap<String, Value>,
) -> Result<Expr, Refused> {
    preset_by(preset, catalog, (parameters, Hearing::Now)).map(|(preset, _)| preset)
}

/// As [`preset`], where `parameters` are `heard` then, with those whose values it is
/// made by.
fn preset_by(
    preset: &ast::Expr,
    catalog: &Catalog,
    (parameters, heard): (&BTreeMap<String, Value>, Hearing),
) -> Result<(Expr, BTreeMap<String, Option<Value>>), Refused> {
    let by = |given, when| {
        let mut terms = Terms::new(catalog, given)?.heard(when);
        let made = terms.expr(preset, &mut Scope::default())?;
        Ok((made, terms.settled))
    };
    match by(parameters, heard) {
        Err(Refused::Parameter(name)) if name == USER => {
            let mut by_nobody = parameters.clone();
            let _none = by_nobody.insert(name.clone(), Value::Null);
            let (made, _) = by(&by_nobody, Hearing::Now)?;
            // It is made by all of them, so it is for these alone.
            let all = parameters.iter();
            let all = all.map(|(given, value)| (given.clone(), Some(value.clone())));
            Ok((made, all.chain([(name, None)]).collect()))
        }
        lowered => lowered,
    }
}

/// What `clause` says of a row that has the value of each of its columns in
/// the place beside the property of that. It may ask for nothing that is another
/// each time.
pub(crate) fn clause(clause: &Clause) -> Result<(Expr, Vec<(PropertyId, Slot)>), Refused> {
    let (catalog, nothing) = (Catalog::default(), BTreeMap::new());
    let mut scope = Scope::default();
    let (says, reads) = clause.over(|column| scope.bind(column));
    let says = Terms::new(&catalog, &nothing)?.expr(says, &mut scope)?;
    Ok((says, reads))
}

/// What a trigger is to do, as `value` says by the variables `reads`, with the place of each.
/// It may ask what of `parameters` is not the query's, and who asks is nobody if they do not
/// say.
pub(crate) fn reaction<'r>(
    value: &ast::Expr,
    reads: impl Iterator<Item = &'r str>,
    parameters: &BTreeMap<String, Value>,
) -> Result<(Expr, Vec<Slot>), Refused> {
    let mut scope = Scope::default();
    let slots = reads.map(|read| scope.bind(read)).collect();
    let catalog = Catalog::default();
    let by_nobody;
    let parameters = if parameters.contains_key(USER) {
        parameters
    } else {
        let nobody = (USER.to_owned(), Value::Null);
        by_nobody = parameters.clone().into_iter().chain([nobody]).collect();
        &by_nobody
    };
    let says = Terms::new(&catalog, parameters)?.expr(value, &mut scope)?;
    Ok((says, slots))
}

/// Not `expr`.
fn not(expr: Expr) -> Expr {
    Expr::Apply(Function::Not, vec![expr])
}

/// Whether `expr` is not NULL.
pub(super) fn is_there(expr: Expr) -> Expr {
    not(Expr::Apply(Function::IsNull, vec![expr]))
}

/// The operands of a `TRIM` of `of`.
fn trimmed<'q>(of: &'q ast::Expr, characters: Option<&'q ast::Expr>) -> Vec<&'q ast::Expr> {
    iter::once(of).chain(characters).collect()
}

/// The refusal of an expression of `kind`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "what has no words of its own is refused all the same"
)]
fn refused(kind: &ExprKind) -> Refused {
    if let ExprKind::FunctionCall { name, .. } = kind {
        return Refused::unsupported(format!("the function {}", name.parts.join(".")));
    }
    Refused::unsupported(match kind {
        ExprKind::ExistsSubquery(_) | ExprKind::ExistsPattern(_) | ExprKind::ValueSubquery(_) => {
            "a query within an expression"
        }
        _ => "this expression",
    })
}

/// What says the time that `kind` does, `DATE()` or the like.
fn present(kind: &ExprKind) -> Option<ExprKind> {
    let (constructor, of) = Constructor::of(kind)?;
    of.is_empty().then(|| constructor.now()).flatten()
}

/// Whether `function` tells when something began, of now where it is not told of what.
const fn begins(function: CypherFunction) -> bool {
    matches!(
        function,
        CypherFunction::TruncateDate
            | CypherFunction::TruncateDatetime
            | CypherFunction::TruncateLocalDatetime
            | CypherFunction::TruncateTime
            | CypherFunction::TruncateLocalTime
    )
}

/// The function that is called by `name` in a plain call.
fn function(name: &str) -> Option<Function> {
    let json = JsonFunction::named(name).map(Function::Json);
    json.or_else(|| PostgresFunction::named(name).map(Function::Postgres))
        .or_else(|| CatalogFunction::named(name).map(Function::System))
        .or_else(|| TextShown::named(name).map(Function::Shown))
        .or_else(|| CypherFunction::from_name(name).map(Function::Cypher))
}

/// What `kind` tells by names, and of what.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the other expressions tell no names"
)]
fn told(kind: &ExprKind) -> Option<(Told, &ast::Expr)> {
    Some(match kind {
        ExprKind::Labels(of) => (Told::Labels, of),
        ExprKind::Label(of) => (Told::Label, of),
        ExprKind::FunctionCall {
            name,
            args,
            distinct,
        } => {
            let what = match CypherFunction::of_call(name, *distinct)? {
                CypherFunction::Keys => Told::Keys,
                CypherFunction::Properties => Told::Properties,
                _ => return None,
            };
            (what, args.first()?)
        }
        _ => return None,
    })
}

/// The function that `kind` calls, and what of.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the other expressions are more than a function of values"
)]
fn called(kind: &ExprKind) -> Option<(Function, Vec<&ast::Expr>)> {
    use Function as F;
    if let Some((constructor, of)) = Constructor::of(kind) {
        let of: Vec<_> = of.iter().collect();
        return (!of.is_empty()).then_some((F::Made(constructor), of));
    }
    Some(match kind {
        ExprKind::DurationBetween {
            left,
            right,
            qualifier,
        } => (F::Between(*qualifier), vec![left, right]),
        ExprKind::IsNull(of) => (F::IsNull, vec![of]),
        ExprKind::BinaryOp { left, op, right } => (F::Binary(*op), vec![left, right]),
        ExprKind::UnaryOp { op, expr: of } => (F::Unary(*op), vec![of]),
        ExprKind::Not(of) => (F::Not, vec![of]),
        ExprKind::Xor(left, right) => (F::Xor, vec![left, right]),
        ExprKind::Compare { left, op, right } => (F::Compare(*op), vec![left, right]),
        ExprKind::AllDifferent(of) => (F::AllDifferent, of.iter().collect()),
        ExprKind::Same(of) => (F::Same, of.iter().collect()),
        ExprKind::Concat(left, right) => (F::Concat, vec![left, right]),
        ExprKind::FunctionCall {
            name,
            args,
            distinct: false,
        } => {
            let function = match name.parts.as_slice() {
                [name] => function(name)?,
                _ => F::Cypher(CypherFunction::of_call(name, false)?),
            };
            (function, args.iter().collect())
        }
        ExprKind::Nodes(of) => (F::Nodes, vec![of]),
        ExprKind::Edges(of) => (F::Edges, vec![of]),
        ExprKind::Source(of) => (F::Source, vec![of]),
        ExprKind::Destination(of) => (F::Destination, vec![of]),
        ExprKind::NullIf(value, null) => (F::NullIf, vec![value, null]),
        ExprKind::ListLiteral(of) | ExprKind::ListConstructor { items: of, .. } => {
            (F::List, of.iter().collect())
        }
        ExprKind::PathLength(of) => (F::PathLength, vec![of]),
        ExprKind::Elements(of) => (F::Elements, vec![of]),
        ExprKind::ElementId(of) => (F::ElementId, vec![of]),
        ExprKind::Upper(of) => (F::Upper, vec![of]),
        ExprKind::Lower(of) => (F::Lower, vec![of]),
        ExprKind::Left(of, length) => (F::Left, vec![of, length]),
        ExprKind::Right(of, length) => (F::Right, vec![of, length]),
        ExprKind::Trim {
            spec,
            trim_char,
            expr: of,
        } => {
            let spec = spec.unwrap_or(TrimSpec::Both);
            (F::Trim(spec), trimmed(of, trim_char.as_deref()))
        }
        ExprKind::FoldString {
            kind,
            expr: of,
            chars,
        } => {
            let spec = match kind {
                StringFoldKind::BTrim => TrimSpec::Both,
                StringFoldKind::LTrim => TrimSpec::Leading,
                StringFoldKind::RTrim => TrimSpec::Trailing,
            };
            (F::Trim(spec), trimmed(of, chars.as_deref()))
        }
        ExprKind::CharLength { expr: of, .. } => (F::CharLength, vec![of]),
        ExprKind::ByteLength { expr: of, .. } => (F::ByteLength, vec![of]),
        ExprKind::Cardinality { expr: of, .. } => (F::Cardinality, vec![of]),
        ExprKind::TrimList { list, count } => (F::Shorten, vec![list, count]),
        ExprKind::ListIndex { list, index } => (F::Entry, vec![list, index]),
        ExprKind::Normalize { expr: of, form } => (F::Normalize(*form), vec![of]),
        ExprKind::PathConstructor { elements } => (F::Walk, elements.iter().collect()),
        ExprKind::Abs(of) => (F::Abs, vec![of]),
        ExprKind::Mod(left, right) => (F::Mod, vec![left, right]),
        ExprKind::Floor(of) => (F::Floor, vec![of]),
        ExprKind::Ceil(of) => (F::Ceil, vec![of]),
        ExprKind::Sqrt(of) => (F::Sqrt, vec![of]),
        ExprKind::Exp(of) => (F::Exp, vec![of]),
        ExprKind::Ln(of) => (F::Ln, vec![of]),
        ExprKind::Log(base, of) => (F::Log, vec![base, of]),
        ExprKind::Log10(of) => (F::Log10, vec![of]),
        ExprKind::Power(base, exponent) => (F::Power, vec![base, exponent]),
        ExprKind::Sin(of) => (F::Sin, vec![of]),
        ExprKind::Cos(of) => (F::Cos, vec![of]),
        ExprKind::Tan(of) => (F::Tan, vec![of]),
        ExprKind::Asin(of) => (F::Asin, vec![of]),
        ExprKind::Acos(of) => (F::Acos, vec![of]),
        ExprKind::Atan(of) => (F::Atan, vec![of]),
        ExprKind::Sinh(of) => (F::Sinh, vec![of]),
        ExprKind::Cosh(of) => (F::Cosh, vec![of]),
        ExprKind::Tanh(of) => (F::Tanh, vec![of]),
        ExprKind::Cot(of) => (F::Cot, vec![of]),
        ExprKind::Degrees(of) => (F::Degrees, vec![of]),
        ExprKind::Radians(of) => (F::Radians, vec![of]),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use leaph_gql::Value;
    use leaph_gql::postgres::CatalogFunction;

    use super::{Terms, zone_of};
    use crate::catalog::Catalog;
    use crate::plan::expr::Expr;
    use crate::plan::given::ZONE;

    #[test]
    fn a_zone_is_the_one_that_is_set() {
        let zone = |set: &[&str]| {
            let set = set.iter().map(|zone| Value::Text((*zone).to_owned()));
            zone_of(&set.map(|zone| (ZONE.to_owned(), zone)).collect())
        };
        assert!(zone(&["Asia/Tokyo"]).unwrap().is_some());
        assert!(zone(&["Asia/Nowhere"]).is_err());
        assert!(zone(&[]).unwrap().is_none());
    }

    #[test]
    fn a_function_of_the_system_is_called_once_for_the_same() {
        let (catalog, parameters) = (Catalog::default(), BTreeMap::new());
        let mut terms = Terms::new(&catalog, &parameters).unwrap();
        let function = CatalogFunction::named("pg_get_viewdef").unwrap();
        for of in [1, 1, 2] {
            let said = terms.said(function, vec![Expr::Constant(Value::Int64(of))]);
            assert!(matches!(said, Ok(Expr::Constant(Value::Null))));
        }
        assert_eq!(terms.into_calls().len(), 2);
    }
}
