//! What an expression is for a row, by what is known of the graph.

pub(crate) mod function;
pub(crate) mod known;

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeSet;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql::ast::{ListQuantifier, ValueType};
use leaph_gql_eval::postgres::SessionZone;
use leaph_gql_eval::scalar::{self, ExprEvaluationError};
use oleaph_data::{PropertyId, Record};
use oleaph_graph::GlobalVertexId;

use super::facts::Facts;
use super::facts::held::Want;
use super::fault::Fault;
use crate::plan::Slot;
use crate::plan::expr::{Expr, Function, Labels, Property};
use crate::row::element::{Edge, Element, Owner};
use crate::row::{Held, Row};
use crate::run::facts::gathered::weight::Weigh;
use oleaph_shares::{Full, Lease};

/// `AND` or `OR`, of three truth values.
type Join = fn(Value, Value) -> Result<Value, ExprEvaluationError>;

/// What is known, and a note of what was looked for in vain.
pub(crate) struct Sight<'f> {
    facts: &'f Facts,
    missing: RefCell<BTreeSet<Want>>,
    /// What is made with it and stays.
    made: RefCell<Lease>,
}

/// What `expr`, which says nothing of any row or graph, comes to.
pub(crate) fn constant(expr: &Expr) -> Result<Value, Fault> {
    Sight::new(&Facts::default()).eval(expr, &Row::default())
}

impl<'f> Sight<'f> {
    /// The sight of `facts`.
    pub(crate) fn new(facts: &'f Facts) -> Self {
        Self {
            facts,
            missing: RefCell::new(BTreeSet::new()),
            made: RefCell::new(facts.lease()),
        }
    }

    /// What was looked for and is not known. Unless it is nothing, what
    /// was made with this sight is to be thrown away.
    pub(crate) fn into_missing(self) -> BTreeSet<Want> {
        self.missing.into_inner()
    }

    /// `made`, which stays at least as long as this does, if there is room for it.
    pub(super) fn keeping<T: Weigh>(&self, made: T) -> Result<T, Full> {
        self.making(made.weight())?;
        Ok(made)
    }

    /// Nothing, if there is room for so many `bytes` that stay as long.
    pub(crate) fn making(&self, bytes: usize) -> Result<(), Full> {
        self.made.borrow_mut().add(bytes)
    }

    /// `known`, and a note of `want`, when it is not.
    fn or_miss<T>(&self, known: Option<T>, want: Want) -> Option<T> {
        if known.is_none() {
            let _new = self.missing.borrow_mut().insert(want);
        }
        known
    }

    /// The vertex whose id is `id`, if there is one; none while that is not
    /// known.
    pub(super) fn vertex(&self, id: &Value) -> Result<Option<GlobalVertexId>, Fault> {
        let vertex = function::vertex(id)?.map(|id| self.facts.vertex(id));
        Ok(vertex.filter(|vertex| self.has(*vertex)))
    }

    /// Whether `vertex` is there, not while that is not known.
    pub(super) fn has(&self, vertex: GlobalVertexId) -> bool {
        let has = self.or_miss(self.facts.has(vertex), Want::Vertex(vertex));
        has.unwrap_or_default()
    }

    /// The id of `vertex`, which stands for itself while it has none.
    pub(crate) fn id(&self, vertex: GlobalVertexId) -> Value {
        let id = self.facts.id(vertex).map(|id| Value::Uint64(id.to_bits()));
        id.unwrap_or_else(|| Element::Id(vertex).into_value())
    }

    /// What is known.
    pub(super) const fn facts(&self) -> &'f Facts {
        self.facts
    }

    /// The labels of `vertex`, none while they are not known.
    pub(crate) fn labels(&self, vertex: GlobalVertexId) -> Result<&'f [NodeLabel], Fault> {
        self.facts.is_there(vertex)?;
        let labels = self.or_miss(self.facts.labels(vertex), Want::Labels(vertex));
        Ok(labels.unwrap_or_default())
    }

    /// The label of `edge`.
    pub(crate) fn label(&self, edge: Edge) -> Result<EdgeLabel, Fault> {
        self.facts.is_linked(edge).map(|()| edge.label())
    }

    /// The record of `owner`, if it is known.
    pub(super) fn record(&self, owner: Owner) -> Result<Option<&'f Record>, Fault> {
        self.is_there(owner)?;
        Ok(self.or_miss(self.facts.record(owner), Want::Record(owner)))
    }

    /// Nothing, unless `owner` is gone.
    fn is_there(&self, owner: Owner) -> Result<(), Fault> {
        match owner {
            Owner::Node(vertex) => self.facts.is_there(vertex),
            Owner::Edge(edge) => self.facts.is_linked(edge),
        }
    }

    /// Asks for all of `owner` that has to be known when some of it is
    /// written, for the entries of indexes and the tables to be kept.
    pub(super) fn keep(&self, owner: Owner) -> Result<(), Fault> {
        if !self.facts.is_indexed(owner) {
            return Ok(());
        }
        let _record = self.record(owner)?;
        if let Owner::Node(vertex) = owner {
            let _labels = self.labels(vertex)?;
        }
        Ok(())
    }

    /// The properties of `owner`, none while they are not known.
    pub(crate) fn properties(
        &self,
        owner: Owner,
    ) -> Result<impl Iterator<Item = (PropertyId, &'f [u8])> + use<'f>, Fault> {
        Ok(self.record(owner)?.into_iter().flat_map(Record::iter))
    }

    /// Whether each of `conditions` is true for `row`.
    pub(super) fn all(&self, conditions: &[Expr], row: &Row) -> Result<bool, Fault> {
        let mut each = conditions
            .iter()
            .map(|condition| self.holds(condition, row));
        let first = each.find(|holds| !matches!(holds, Ok(Some(true))));
        first.transpose().map(|not| not.is_none())
    }

    /// Whether `condition` is true for `row`, if that is known.
    pub(super) fn holds(&self, condition: &Expr, row: &Row) -> Result<Option<bool>, Fault> {
        Ok(scalar::truthy(self.eval(condition, row)?)?)
    }

    /// What `expr` is for `row`.
    ///
    /// Expressions nest as deep as a query may, so this keeps next to
    /// nothing of its own on the stack: each kind that has more to it is
    /// a function by itself, and none of them goes on to a part of it from
    /// within an iterator.
    pub(super) fn eval(&self, expr: &Expr, row: &Row) -> Result<Value, Fault> {
        match expr {
            Expr::Constant(value) => Ok(value.clone()),
            Expr::Given(name) => self.facts.given(name).cloned(),
            Expr::Bound(slot) => Ok(row.held(*slot).value().into_owned()),
            Expr::Property(of, property) => self.property(of, property, row),
            Expr::Labeled(of, labels) => self.labeled(of, labels, row),
            Expr::And(both) => self.either(both, scalar::eval_and_expr, row),
            Expr::Or(either) => self.either(either, scalar::eval_or_expr, row),
            Expr::Apply(function, arguments) => self.applied(*function, arguments, row),
            Expr::Cast(of, target) => self.cast(of, target, row),
            Expr::Local(zone, of) => self.local(zone, of, row),
            Expr::Case(cases, otherwise) => self.case(cases, otherwise, row),
            Expr::Coalesce(of) => self.first(of, row),
            Expr::Record(fields) => self.fields(fields, row),
            Expr::Let(slot, parts) => self.within(*slot, parts, row),
            Expr::Each(quantifier, slot, parts) => self.so_many(*quantifier, *slot, parts, row),
        }
    }

    /// What `expr` is for `row`, as a row holds it: what one has is not copied.
    fn part<'r>(&self, expr: &Expr, row: &'r Row) -> Result<Cow<'r, Held>, Fault> {
        if let Expr::Bound(slot) = expr {
            Ok(Cow::Borrowed(row.held(*slot)))
        } else {
            self.eval(expr, row).map(|value| Cow::Owned(value.into()))
        }
    }

    /// What each of `exprs` is for `row`.
    fn each(&self, exprs: &[Expr], row: &Row) -> Result<Vec<Value>, Fault> {
        let mut values = Vec::with_capacity(exprs.len());
        for expr in exprs {
            values.push(self.eval(expr, row)?);
        }
        Ok(values)
    }

    /// `function` of `arguments`.
    fn applied(&self, function: Function, arguments: &[Expr], row: &Row) -> Result<Value, Fault> {
        let arguments = self.each(arguments, row)?;
        if let Function::System(function) = function {
            return Ok(self.facts.tell(function, &arguments)?);
        }
        let value = function::apply(function, arguments)?;
        Ok(match (function, Element::of(&value)) {
            (Function::ElementId, Some(Element::Id(vertex))) => self.id(*vertex),
            (Function::VertexOf, Some(Element::Node(id))) => {
                Element::Node(self.facts.vertex(*id)).into_value()
            }
            _ => value,
        })
    }

    /// `of` as a `target`.
    fn cast(&self, of: &Expr, target: &ValueType, row: &Row) -> Result<Value, Fault> {
        function::cast(self.eval(of, row)?, target)
    }

    /// `expr`, a function of values or a `CAST`, by clocks set to `zone`.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "nothing else goes by clocks"
    )]
    fn local(&self, zone: &SessionZone, expr: &Expr, row: &Row) -> Result<Value, Fault> {
        match expr {
            Expr::Cast(of, target) => Ok(zone.cast(self.eval(of, row)?, target)?),
            Expr::Apply(function, arguments) => {
                function::local(zone, *function, self.each(arguments, row)?)
            }
            other => self.eval(other, row),
        }
    }

    /// The result of the first of `cases` whose condition is true, or what it
    /// is `otherwise`.
    fn case(&self, cases: &[(Expr, Expr)], otherwise: &Expr, row: &Row) -> Result<Value, Fault> {
        for (condition, result) in cases {
            if self.holds(condition, row)? == Some(true) {
                return self.eval(result, row);
            }
        }
        self.eval(otherwise, row)
    }

    /// The first of `exprs` that is not NULL.
    fn first(&self, exprs: &[Expr], row: &Row) -> Result<Value, Fault> {
        for expr in exprs {
            let value = self.eval(expr, row)?;
            if value != Value::Null {
                return Ok(value);
            }
        }
        Ok(Value::Null)
    }

    /// The record of `fields`.
    fn fields(&self, fields: &[(String, Expr)], row: &Row) -> Result<Value, Fault> {
        let mut record = Vec::with_capacity(fields.len());
        for (name, value) in fields {
            record.push((name.clone(), self.eval(value, row)?));
        }
        Ok(Value::Record(record))
    }

    /// The second of `parts` where `slot` is the first.
    fn within(&self, slot: Slot, parts: &[Expr; 2], row: &Row) -> Result<Value, Fault> {
        let [value, body] = parts;
        self.eval(body, &row.with([(slot, self.eval(value, row)?)]))
    }

    /// Whether the second of `parts` is true of so many entries of the first,
    /// where `slot` is the entry.
    fn so_many(
        &self,
        quantifier: ListQuantifier,
        slot: Slot,
        parts: &[Expr; 2],
        row: &Row,
    ) -> Result<Value, Fault> {
        let [list, holds] = parts;
        let list = self.eval(list, row)?;
        if list == Value::Null {
            return Ok(list);
        }
        let Value::List(entries) = list else {
            return Err(Fault::NotAList);
        };
        let each = entries.into_iter();
        let each = each.map(|entry| self.holds(holds, &row.with([(slot, entry)])));
        function::so_many(quantifier, each)
    }

    /// What `join`, an `AND` or an `OR`, makes of `parts`. The second is
    /// not looked at when the first settles it: when it comes to the same
    /// with a NULL.
    fn either(&self, parts: &[Expr; 2], join: Join, row: &Row) -> Result<Value, Fault> {
        let [left, right] = parts;
        let first = self.eval(left, row)?;
        if first != Value::Null && join(first.clone(), Value::Null)? == first {
            return Ok(first);
        }
        Ok(join(first, self.eval(right, row)?)?)
    }

    /// The `property` of `of`.
    fn property(&self, of: &Expr, property: &Property, row: &Row) -> Result<Value, Fault> {
        match &*self.part(of, row)? {
            Held::Element(element) => {
                let owner = element.owner().ok_or(Fault::NoProperties)?;
                self.kept(owner, property)
            }
            Held::Value(Value::Null) => Ok(Value::Null),
            Held::Value(Value::Record(fields)) => {
                let named = fields.iter().find(|(name, _)| **name == *property.name);
                Ok(named.map_or(Value::Null, |(_, value)| value.clone()))
            }
            Held::Value(Value::Json(whole)) => {
                let field = whole.root().field(&property.name);
                Ok(field.map_or(Value::Null, |field| Value::Json(field.to_json())))
            }
            Held::Value(_) => Err(Fault::NoProperties),
        }
    }

    /// What `owner` keeps under `property`.
    fn kept(&self, owner: Owner, property: &Property) -> Result<Value, Fault> {
        let Some(number) = property.number else {
            return Ok(Value::Null);
        };
        self.is_there(owner)?;
        let kept = self.facts.property(owner, number).unwrap_or_else(|want| {
            let _new = self.missing.borrow_mut().insert(want);
            None
        });
        Ok(kept.map_or(Ok(Value::Null), Value::from_binary_bytes)?)
    }

    /// Whether `of` has `labels`.
    fn labeled(&self, of: &Expr, labels: &Labels, row: &Row) -> Result<Value, Fault> {
        match &*self.part(of, row)? {
            Held::Value(Value::Null) => Ok(Value::Null),
            Held::Element(Element::Node(vertex)) => {
                Ok(Value::Bool(labels.fit_node(self.labels(*vertex)?)))
            }
            Held::Element(Element::Edge(edge)) => {
                Ok(Value::Bool(labels.fit_edge(self.label(*edge)?)))
            }
            Held::Element(_) | Held::Value(_) => Err(Fault::NoLabels),
        }
    }
}
