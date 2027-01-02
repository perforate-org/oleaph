//! What an expression is for a row, by what is known of the graph.

pub(crate) mod function;
pub(crate) mod known;
pub(crate) mod named;
mod shown;
pub(crate) mod turning;

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeSet;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql::ast::{ListQuantifier, ValueType};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql_eval::attempt::attempted;
use leaph_gql_eval::part::part_of;
use leaph_gql_eval::postgres::{SessionZone, remade};
use leaph_gql_eval::scalar::{self, ExprEvaluationError};
use oleaph_data::{PropertyId, Record};
use oleaph_graph::GlobalVertexId;

use self::turning::{After, Grown, Toil, lengthened, turned};
use super::facts::Facts;
use super::facts::held::Want;
use super::fault::Fault;
use crate::plan::Slot;
use crate::plan::expr::{Expr, Function, Labels, Property, Turn, Turns, is_in_place};
use crate::row::element::{Edge, Element, Owner};
use crate::row::{Held, Part, Row};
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
    /// The turns that were made.
    toil: Toil,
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
            toil: Toil::default(),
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

    /// Whether something was looked for and is not known.
    fn is_short(&self) -> bool {
        !self.missing.borrow().is_empty()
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
            Expr::Told(what, by, of) => self.told((*what, by), of, row),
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
            Expr::Every(slot, parts) => self.every(*slot, parts, row),
            Expr::Reduced(slots, parts) => self.reduced(*slots, parts, row),
            Expr::Iterated(turns) => self.iterated(turns, row),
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
        if let Some(entry) = self.of_array(function, arguments, row)? {
            return Ok(entry);
        }
        if let (Function::Postgres(PostgresFunction::Attempt), [value]) = (function, arguments) {
            return self.attempt(value, row);
        }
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

    /// What comes of computing `value`: an error of it is a value as well.
    fn attempt(&self, value: &Expr, row: &Row) -> Result<Value, Fault> {
        Ok(attempted(match self.eval(value, row) {
            Ok(value) => Ok(value),
            Err(why) => Err(why.failed()?),
        }))
    }

    /// What `function` of `arguments` is, if that is an entry of an array that `row` has, or how
    /// many there are: these are not copied for it.
    fn of_array(
        &self,
        function: Function,
        arguments: &[Expr],
        row: &Row,
    ) -> Result<Option<Value>, Fault> {
        let (Function::Postgres(function), [Expr::Bound(slot), place]) = (function, arguments)
        else {
            return Ok(None);
        };
        let Part::Value(Value::List(entries)) = row.held(*slot).part() else {
            return Ok(None);
        };
        let place = self.eval(place, row)?;
        let Some(place) = place.as_i128() else {
            return Ok(None);
        };
        Ok(function::of_array(function, entries, place))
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
                if let Some(entry) = self.of_array(*function, arguments, row)? {
                    return Ok(entry);
                }
                function::local(zone, *function, self.each(arguments, row)?)
            }
            other => self.eval(other, row),
        }
    }

    /// The result of the first of `cases` whose condition is true, or what it
    /// is `otherwise`.
    fn case(&self, cases: &[(Expr, Expr)], otherwise: &Expr, row: &Row) -> Result<Value, Fault> {
        self.eval(self.chosen_of(cases, row)?.unwrap_or(otherwise), row)
    }

    /// What `turns` come to for `row`.
    fn iterated(&self, turns: &Turns, row: &Row) -> Result<Value, Fault> {
        let mut row = row.clone();
        let mut lease = self.facts().lease();
        let mut weights = Vec::with_capacity(turns.first.len());
        for (slot, first) in turns.slots.iter().zip(&turns.first) {
            let value = self.eval(first, &row)?;
            weights.push(value.weight());
            row.put(*slot, value);
        }
        let others = turns.slots.get(turns.first.len()..).unwrap_or_default();
        while self.holds(&turns.goes_on, &row)? == Some(true) {
            self.toil.turn()?;
            let mut grown = Grown::default();
            for (slot, step) in others.iter().zip(&turns.steps) {
                let held = (&*turns.slots, &*weights);
                let (value, weight) = self.step(held, step, &grown, &mut row)?;
                grown.note(*slot, weight);
                row.put(*slot, value);
            }
            let after = turns.slots.iter().zip(&turns.next);
            let after = after.map(|(slot, next)| self.after(*slot, next, &row));
            let after = after.collect::<Result<_, _>>()?;
            turned((&turns.slots, &grown), after, &mut row, &mut weights);
            lease.hold(weights.iter().copied().fold(0, usize::saturating_add))?;
            // What is made of something that is not known may go on for good.
            if self.is_short() {
                return Ok(Value::Null);
            }
        }
        self.eval(&turns.made, &row)
    }

    /// What `turn` comes to, and what it weighs if that is known, where what lies in `slots` is of
    /// these `weights` and what this turn made has `grown`.
    fn step(
        &self,
        (slots, weights): (&[Slot], &[usize]),
        turn: &Turn,
        grown: &Grown,
        row: &mut Row,
    ) -> Result<(Held, Option<usize>), Fault> {
        let Some(from) = turn.spends else {
            return Ok((self.eval(&turn.value, row)?.into(), None));
        };
        let place = slots.iter().position(|slot| *slot == from);
        let weight = place.and_then(|place| weights.get(place)).copied();
        self.spending((from, grown.of(from).or(weight)), &turn.value, row)
    }

    /// What `step` comes to, which is the last that reads the array in the place `from` of `row`,
    /// and what it weighs if that is known as `weight` of the array: where it is that array or
    /// more of it, it is taken from there.
    fn spending(
        &self,
        (from, weight): (Slot, Option<usize>),
        step: &Expr,
        row: &mut Row,
    ) -> Result<(Held, Option<usize>), Fault> {
        let step = self.leaf(step, row)?;
        if step.is_bound(from) {
            return Ok((row.take(from), weight));
        }
        if let Expr::Apply(Function::Postgres(function), arguments) = step
            && is_in_place(*function)
            && let Some((first, others)) = arguments.split_first()
            && first.is_bound(from)
        {
            let others = self.each(others, row)?;
            let array = Value::from(row.take(from));
            let weight = weight.and_then(|weight| lengthened(&array, *function, &others, weight));
            return Ok((remade(*function, array, &others)?.into(), weight));
        }
        Ok((self.eval(step, row)?.into(), None))
    }

    /// What `next` comes to be for `row`, if that is one of several for what is true of it.
    fn leaf<'e>(&self, mut next: &'e Expr, row: &Row) -> Result<&'e Expr, Fault> {
        while let Expr::Case(cases, otherwise) = next {
            next = self.chosen_of(cases, row)?.unwrap_or(otherwise);
        }
        Ok(next)
    }

    /// What becomes of what lies in `slot` of `row` if `next` says it.
    fn after(&self, slot: Slot, next: &Expr, row: &Row) -> Result<After, Fault> {
        let next = self.leaf(next, row)?;
        After::of(slot, next).map_or_else(|| Ok(After::Made(self.eval(next, row)?)), Ok)
    }

    /// What goes with the first of `cases` whose condition is true.
    fn chosen_of<'e>(
        &self,
        cases: &'e [(Expr, Expr)],
        row: &Row,
    ) -> Result<Option<&'e Expr>, Fault> {
        for (condition, result) in cases {
            if self.holds(condition, row)? == Some(true) {
                return Ok(Some(result));
            }
        }
        Ok(None)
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
        let Some(entries) = self.entries(list, row)? else {
            return Ok(Value::Null);
        };
        let each = entries.into_iter();
        let each = each.map(|entry| self.holds(holds, &row.with([(slot, entry)])));
        function::so_many(quantifier, each)
    }

    /// The entries of the list that `expr` is; `None` if it is NULL.
    fn entries(&self, expr: &Expr, row: &Row) -> Result<Option<Vec<Value>>, Fault> {
        let value = self.eval(expr, row)?;
        if value == Value::Null {
            return Ok(None);
        }
        let Value::List(entries) = value else {
            return Err(Fault::NotAList);
        };
        Ok(Some(entries))
    }

    /// The list of what the third of `parts` is for each entry of the first of which the second is
    /// true, where `slot` is the entry.
    fn every(&self, slot: Slot, parts: &[Expr; 3], row: &Row) -> Result<Value, Fault> {
        let [list, holds, made] = parts;
        let Some(entries) = self.entries(list, row)? else {
            return Ok(Value::Null);
        };
        let mut every = Vec::new();
        for entry in entries {
            let within = row.with([(slot, entry)]);
            if self.holds(holds, &within)? == Some(true) {
                every.push(self.eval(made, &within)?);
            }
        }
        Ok(Value::List(every))
    }

    /// What the third of `parts` comes to, entry after entry of the second, where the first of
    /// `slots` is what it came to before, at first the first, and the other is the entry.
    fn reduced(&self, slots: [Slot; 2], parts: &[Expr; 3], row: &Row) -> Result<Value, Fault> {
        let [first, list, next] = parts;
        let [before, slot] = slots;
        let mut value = self.eval(first, row)?;
        let Some(entries) = self.entries(list, row)? else {
            return Ok(Value::Null);
        };
        for entry in entries {
            value = self.eval(next, &row.with([(before, value), (slot, entry)]))?;
        }
        Ok(value)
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
        match self.part(of, row)?.part() {
            Part::Element(element) => {
                let owner = element.owner().ok_or(Fault::NoProperties)?;
                self.kept(owner, property)
            }
            Part::Value(Value::Null) => Ok(Value::Null),
            Part::Value(Value::Record(fields)) => {
                let named = fields.iter().find(|(name, _)| **name == *property.name);
                Ok(named.map_or(Value::Null, |(_, value)| value.clone()))
            }
            Part::Value(Value::Json(whole)) => {
                let field = whole.root().field(&property.name);
                Ok(field.map_or(Value::Null, |field| Value::Json(field.to_json())))
            }
            Part::Value(value) => {
                part_of(value, &property.name).map_or(Err(Fault::NoProperties), |part| Ok(part?))
            }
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
        match self.part(of, row)?.part() {
            Part::Value(Value::Null) => Ok(Value::Null),
            Part::Element(Element::Node(vertex)) => {
                Ok(Value::Bool(labels.fit_node(self.labels(*vertex)?)))
            }
            Part::Element(Element::Edge(edge)) => {
                Ok(Value::Bool(labels.fit_edge(self.label(*edge)?)))
            }
            Part::Element(_) | Part::Value(_) => Err(Fault::NoLabels),
        }
    }
}
