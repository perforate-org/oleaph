//! What a query computes of one row, and of a group of them.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::sync::Arc;

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql::ast::{
    AggregateFunc, BinaryOp, CmpOp, CypherFunction, DurationQualifier, ListQuantifier, NormalForm,
    StringPredicateKind, TrimSpec, TruthValue, UnaryOp, ValueType,
};
use leaph_gql::dialect::TextShown;
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::{CatalogFunction, PostgresFunction};
use leaph_gql_eval::construct::Constructor;
use leaph_gql_eval::cypher::CypherOperator;
use leaph_gql_eval::postgres::SessionZone;
use oleaph_data::PropertyId;

use super::Slot;
use crate::catalog::Catalog;

/// The name of a property, and its number if the space has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Property {
    /// As the query writes it: the field of a record.
    pub name: Arc<str>,
    /// What a vertex keeps it under; `None` when none has any.
    pub number: Option<PropertyId>,
}

/// What labels an element must have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Labels {
    /// This one, whose number depends on what it is a label of; `None`
    /// when the space has none of the name.
    Is(Option<NodeLabel>, Option<EdgeLabel>),
    /// Any.
    Any,
    /// What both want.
    Both(Box<[Self; 2]>),
    /// What one of them wants.
    One(Box<[Self; 2]>),
    /// Not what it wants.
    Not(Box<Self>),
}

impl Labels {
    /// Whether a vertex with `labels` fits.
    pub(crate) fn fit_node(&self, labels: &[NodeLabel]) -> bool {
        match self {
            Self::Is(label, _) => label.is_some_and(|label| labels.contains(&label)),
            Self::Any => !labels.is_empty(),
            Self::Both(both) => both.iter().all(|one| one.fit_node(labels)),
            Self::One(either) => either.iter().any(|one| one.fit_node(labels)),
            Self::Not(not) => !not.fit_node(labels),
        }
    }

    /// Whether an edge of `label` fits.
    pub(crate) fn fit_edge(&self, label: EdgeLabel) -> bool {
        match self {
            Self::Is(_, wanted) => *wanted == Some(label),
            Self::Any => true,
            Self::Both(both) => both.iter().all(|one| one.fit_edge(label)),
            Self::One(either) => either.iter().any(|one| one.fit_edge(label)),
            Self::Not(not) => !not.fit_edge(label),
        }
    }
}

/// A function of values alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Function {
    /// `+`, `-`, `*`, `/`.
    Binary(BinaryOp),
    /// A sign.
    Unary(UnaryOp),
    /// `=`, `<` and so on.
    Compare(CmpOp),
    /// The same, false of what does not compare: what is wanted of whatever
    /// someone is to see.
    Meets(CmpOp),
    /// `NOT`.
    Not,
    /// `XOR`.
    Xor,
    /// `IS NULL`.
    IsNull,
    /// `IS TRUE` and so on.
    IsTruth(TruthValue),
    /// Whether two are equal, where a simple `CASE` asks: never unknown.
    Matches,
    /// `ALL_DIFFERENT`.
    AllDifferent,
    /// `SAME`.
    Same,
    /// `IN`: whether the first is equal to one of the others.
    In,
    /// `LIKE`, `STARTS WITH` and so on: whether a text is like another, whose
    /// escape character may follow.
    IsLike(StringPredicateKind),
    /// `IS SOURCE OF`.
    IsSource,
    /// `IS DESTINATION OF`.
    IsDestination,
    /// `IS DIRECTED`.
    IsDirected,
    /// `NULLIF`.
    NullIf,
    /// The list of its arguments.
    List,
    /// `||`.
    Concat,
    /// One of JSON documents.
    Json(JsonFunction),
    /// One that only `PostgreSQL` has.
    Postgres(PostgresFunction),
    /// One that says what the system's tables have of something.
    System(CatalogFunction),
    /// Where a text has the words of a query.
    Shown(TextShown),
    /// One of texts and lists that Cypher has.
    Cypher(CypherFunction),
    /// An operator that Cypher has of its own.
    Operator(CypherOperator),
    /// A date, a time or a duration, of a text or a record that says it.
    Made(Constructor),
    /// `DURATION_BETWEEN`.
    Between(Option<DurationQualifier>),
    /// `UPPER`.
    Upper,
    /// `LOWER`.
    Lower,
    /// `LEFT`.
    Left,
    /// `RIGHT`.
    Right,
    /// `TRIM` of a text, of spaces or of the characters of another.
    Trim(TrimSpec),
    /// `CHAR_LENGTH`.
    CharLength,
    /// `BYTE_LENGTH`.
    ByteLength,
    /// `CARDINALITY`.
    Cardinality,
    /// `TRIM` of a list, of so many of its last entries.
    Shorten,
    /// `list[index]`.
    Entry,
    /// `list[from..to]`.
    Slice,
    /// `NORMALIZE`.
    Normalize(NormalForm),
    /// `IS NORMALIZED`.
    IsNormalized(NormalForm),
    /// `PATH`: the walk that its elements make up.
    Walk,
    /// `PATH_LENGTH`.
    PathLength,
    /// `ELEMENTS`.
    Elements,
    /// `NODES` of a walk.
    Nodes,
    /// `EDGES` of a walk.
    Edges,
    /// `SOURCE`: the vertex that an edge leaves.
    Source,
    /// `DESTINATION`: the one that it enters.
    Destination,
    /// `ELEMENT_ID`.
    ElementId,
    /// The vertex that has an id, whether it is there or not; NULL for what
    /// is no vertex's.
    VertexOf,
    /// `ABS`.
    Abs,
    /// `FLOOR`.
    Floor,
    /// `CEIL`.
    Ceil,
    /// `SQRT`.
    Sqrt,
    /// `EXP`.
    Exp,
    /// `LN`.
    Ln,
    /// `LOG10`.
    Log10,
    /// `LOG`.
    Log,
    /// `MOD`.
    Mod,
    /// `POWER`.
    Power,
    /// `SIN`.
    Sin,
    /// `COS`.
    Cos,
    /// `TAN`.
    Tan,
    /// `ASIN`.
    Asin,
    /// `ACOS`.
    Acos,
    /// `ATAN`.
    Atan,
    /// `SINH`.
    Sinh,
    /// `COSH`.
    Cosh,
    /// `TANH`.
    Tanh,
    /// `COT`.
    Cot,
    /// `DEGREES`.
    Degrees,
    /// `RADIANS`.
    Radians,
}

impl Function {
    /// The operator of Cypher that is written as this one of GQL, or this itself if Cypher has no
    /// other.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "Cypher has the functions not named here as GQL has them"
    )]
    pub(crate) const fn in_cypher(self) -> Self {
        Self::Operator(match self {
            Self::Binary(op @ (BinaryOp::Add | BinaryOp::Sub | BinaryOp::Div)) => {
                CypherOperator::Binary(op)
            }
            Self::Compare(op) => CypherOperator::Compare(op),
            Self::In => CypherOperator::In,
            Self::IsLike(kind) => CypherOperator::Like(kind),
            Self::Cardinality => CypherOperator::Size,
            other => return other,
        })
    }

    /// The operator of GQL that is written as this one of Cypher, or this itself if it is none of
    /// Cypher's. Of values of one kind the two say the same, and of others no index has an answer.
    pub(crate) const fn in_gql(self) -> Self {
        let Self::Operator(operator) = self else {
            return self;
        };
        match operator {
            CypherOperator::Binary(op) => Self::Binary(op),
            CypherOperator::Compare(op) => Self::Compare(op),
            CypherOperator::In => Self::In,
            CypherOperator::Like(kind) => Self::IsLike(kind),
            CypherOperator::Size => Self::Cardinality,
        }
    }
}

/// What is told of an element by the names that a catalog has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Told {
    /// `LABELS`: the names of its labels.
    Labels,
    /// `LABEL`: the name of the one that it has.
    Label,
    /// `KEYS`: the names of its properties.
    Keys,
    /// `PROPERTIES`: the record of them.
    Properties,
    /// The same, or a value that has none as it is: what Cypher takes an entry of.
    Whole,
}

/// What is computed of a row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Expr {
    /// The same of each.
    Constant(Value),
    /// What a parameter of the query was given: the same of each, too, but
    /// for the plan to be made without knowing it.
    Given(Arc<str>),
    /// What a variable is.
    Bound(Slot),
    /// What a vertex or a record has under a property.
    Property(Box<Self>, Property),
    /// Whether an element has these labels.
    Labeled(Box<Self>, Labels),
    /// What is told of an element by the names in a catalog, which has those alone.
    Told(Told, Arc<Catalog>, Box<Self>),
    /// Whether both are true, the second only looked at when it matters.
    And(Box<[Self; 2]>),
    /// Whether one is true, likewise.
    Or(Box<[Self; 2]>),
    /// A function of values.
    Apply(Function, Vec<Self>),
    /// `CAST`.
    Cast(Box<Self>, ValueType),
    /// A function of values or a `CAST`, by clocks that are those of a zone.
    Local(Arc<SessionZone>, Box<Self>),
    /// What goes with the first condition that is true, or the last.
    Case(Vec<(Self, Self)>, Box<Self>),
    /// The first that is not NULL.
    Coalesce(Vec<Self>),
    /// A record.
    Record(Vec<(String, Self)>),
    /// The third, where the variable is the second.
    Let(Slot, Box<[Self; 2]>),
    /// Whether so many entries of the first, a list, are such that the second
    /// is true where the variable is the entry.
    Each(ListQuantifier, Slot, Box<[Self; 2]>),
    /// The list of what the third is for each entry of the first, a list, of which the second is
    /// true where the variable is the entry.
    Every(Slot, Box<[Self; 3]>),
    /// What the third comes to, entry after entry of the second, a list: the first variable is what
    /// it came to before, at first the first, and the other one is the entry.
    Reduced([Slot; 2], Box<[Self; 3]>),
    /// What something comes to, turn after turn.
    Iterated(Box<Turns>),
}

/// What is made of values turn after turn, while something is true of them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Turns {
    /// Where the values that one turn leaves to the next lie, and then what else a turn works out.
    pub slots: Vec<Slot>,
    /// What the first of these are to begin with.
    pub first: Vec<Expr>,
    /// What has to be true for there to be another turn.
    pub goes_on: Expr,
    /// What a turn puts in the other places, one after another.
    pub steps: Vec<Turn>,
    /// What the values are after a turn, each by what they all were in it.
    pub next: Vec<Expr>,
    /// What all comes to once there is no other turn.
    pub made: Expr,
}

/// Something that is worked out in each turn.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Turn {
    /// What it is.
    pub value: Expr,
    /// The place of an array that it is, maybe with something added, and that nothing reads any
    /// more before there is another in it: that may be taken from there.
    pub spends: Option<Slot>,
}

/// Whether `function` makes of an array another that has most of it.
pub(crate) const fn is_in_place(function: PostgresFunction) -> bool {
    matches!(
        function,
        PostgresFunction::Appended | PostgresFunction::Catenated | PostgresFunction::Assigned
    )
}

impl Turns {
    /// The expressions it is made of.
    fn exprs(&mut self) -> Vec<&mut Expr> {
        let first = self.first.iter_mut().chain([&mut self.goes_on]);
        let steps = self.steps.iter_mut().map(|step| &mut step.value);
        let turn = steps.chain(&mut self.next);
        first.chain(turn).chain([&mut self.made]).collect()
    }
}

impl Expr {
    /// Whether it is what lies in `slot`, and nothing made of it.
    pub(crate) fn is_bound(&self, slot: Slot) -> bool {
        matches!(self, Self::Bound(own) if *own == slot)
    }

    /// The expressions it is made of.
    pub(crate) fn children(&mut self) -> Vec<&mut Self> {
        match self {
            Self::Constant(_) | Self::Given(_) | Self::Bound(_) => Vec::new(),
            Self::Property(of, _)
            | Self::Labeled(of, _)
            | Self::Told(_, _, of)
            | Self::Cast(of, _)
            | Self::Local(_, of) => {
                vec![of]
            }
            Self::And(both) | Self::Or(both) | Self::Let(_, both) | Self::Each(_, _, both) => {
                both.iter_mut().collect()
            }
            Self::Every(_, all) | Self::Reduced(_, all) => all.iter_mut().collect(),
            Self::Apply(_, all) | Self::Coalesce(all) => all.iter_mut().collect(),
            Self::Case(cases, last) => {
                let cases = cases.iter_mut().flat_map(|(when, then)| [when, then]);
                cases.chain([&mut **last]).collect()
            }
            Self::Record(fields) => fields.iter_mut().map(|(_, value)| value).collect(),
            Self::Iterated(turns) => turns.exprs(),
        }
    }

    /// The places that it fills for a part of itself.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the others have no variable of their own"
    )]
    pub(crate) const fn fills(&self) -> &[Slot] {
        match self {
            Self::Let(slot, _) | Self::Each(_, slot, _) | Self::Every(slot, _) => {
                std::slice::from_ref(slot)
            }
            Self::Reduced(slots, _) => slots,
            Self::Iterated(turns) => turns.slots.as_slice(),
            _ => &[],
        }
    }
}

impl Fold {
    /// The expressions it is made of.
    pub(crate) fn exprs(&mut self) -> Vec<&mut Expr> {
        let keys = self.order.iter_mut().map(|(key, _)| key);
        let parts = [&mut self.value, &mut self.fraction, &mut self.filter];
        parts.into_iter().flatten().chain(keys).collect()
    }
}

/// How the rows go that a key orders.
pub(crate) type Order = leaph_gql_eval::sort_order::SortKey;

/// Whether what is more comes first in `order`.
pub(crate) fn is_down(order: Order) -> bool {
    let [less, more] = [Value::Int64(0), Value::Int64(1)];
    order.compare(&less, &more) == Ok(Ordering::Greater)
}

/// What is made of a group of rows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fold {
    /// The aggregate.
    pub function: AggregateFunc,
    /// Its operand; none for a count of rows.
    pub value: Option<Expr>,
    /// The fraction of a percentile.
    pub fraction: Option<Expr>,
    /// Whether an operand counts twice.
    pub repeats: super::Repeats,
    /// The rows that count.
    pub filter: Option<Expr>,
    /// The keys that they go in the order of, where that matters.
    pub order: Vec<(Expr, Order)>,
}

/// Adds each place that `expr` reads or fills to `places`.
pub(crate) fn reads(expr: &mut Expr, places: &mut BTreeSet<Slot>) {
    places.extend(expr.fills());
    if let Expr::Bound(slot) = expr {
        let _is_new = places.insert(*slot);
    }
    for child in expr.children() {
        reads(child, places);
    }
}

/// The places that `expr` reads of a row, and none that it fills for itself.
pub(crate) fn reads_outside(expr: &Expr) -> BTreeSet<Slot> {
    let mut places = BTreeSet::new();
    for child in expr.clone().children() {
        places.extend(reads_outside(child));
    }
    for slot in expr.fills() {
        let _was_read = places.remove(slot);
    }
    if let Expr::Bound(slot) = expr {
        let _is_new = places.insert(*slot);
    }
    places
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeLabel};

    use std::collections::BTreeSet;

    use super::{Expr, Labels, reads_outside};
    use crate::plan::Slot;

    #[test]
    fn what_a_list_is_reduced_by_is_not_read_of_a_row() {
        let list = Slot::FIRST;
        let sum = list.next();
        let entry = sum.next();
        let step = Expr::Coalesce(vec![Expr::Bound(sum), Expr::Bound(entry)]);
        let parts = [Expr::Coalesce(Vec::new()), Expr::Bound(list), step];
        let reduced = Expr::Reduced([sum, entry], Box::new(parts));
        assert_eq!(reads_outside(&reduced), BTreeSet::from([list]));
    }

    #[test]
    fn labels_are_wanted_together_apart_or_not_at_all() {
        let [person, admin] = [1, 2].map(NodeLabel::new);
        let is = |label| Labels::Is(Some(label), Some(EdgeLabel::new(7)));
        let both = Labels::Both(Box::new([is(person), is(admin)]));
        let one = Labels::One(Box::new([is(person), is(admin)]));
        let not = Labels::Not(Box::new(is(person)));
        let fit = |labels: &[NodeLabel]| {
            [&is(person), &both, &one, &not, &Labels::Any].map(|wanted| wanted.fit_node(labels))
        };
        assert_eq!(fit(&[]), [false, false, false, true, false]);
        assert_eq!(fit(&[person]), [true, false, true, false, true]);
        assert_eq!(fit(&[admin]), [false, false, true, true, true]);
        assert_eq!(fit(&[person, admin]), [true, true, true, false, true]);
        let fit_edge = |label| [&is(person), &not].map(|wanted| wanted.fit_edge(label));
        assert_eq!(fit_edge(EdgeLabel::new(7)), [true, false]);
        assert_eq!(fit_edge(EdgeLabel::new(8)), [false, true]);
        assert!(Labels::Any.fit_edge(EdgeLabel::new(8)), "an edge has one");
    }
}
