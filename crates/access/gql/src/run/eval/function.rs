//! Functions of values alone.

use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::{
    CmpOp, Keyword, ListQuantifier, NormalForm, StringPredicateKind, TrimSpec, TruthValue,
    ValueType,
};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql_eval::cast::eval_cast_expr;
use leaph_gql_eval::construct::duration_between;
use leaph_gql_eval::cypher::{CypherOperator, eval_cypher_function, eval_cypher_operator};
use leaph_gql_eval::json::eval_json_function;
use leaph_gql_eval::postgres::{SessionZone, eval_postgres_function};
use leaph_gql_eval::scalar::{self, ExprEvaluationError};
use oleaph_graph::GlobalVertexId;
use unicode_normalization::UnicodeNormalization as _;

use super::shown::shown;
use crate::plan::expr::Function;
use crate::row::element::{Element, Walk};
use crate::run::facts::changed::is_new;
use crate::run::fault::Fault;

/// An operand of a kind that the function does not take.
const INVALID: Fault = Fault::Value(ExprEvaluationError::InvalidValue);

/// What `function` makes of `arguments`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the functions not named here take one operand or two"
)]
pub(in crate::run) fn apply(function: Function, arguments: Vec<Value>) -> Result<Value, Fault> {
    let arguments = match function {
        Function::List => return Ok(Value::List(arguments)),
        // The id of a new vertex is something, if not known yet.
        Function::IsNull | Function::VertexOf => arguments,
        Function::Compare(_)
        | Function::Meets(_)
        | Function::Matches
        | Function::In
        | Function::Operator(CypherOperator::Compare(_) | CypherOperator::In)
        | Function::AllDifferent
        | Function::Same => arguments.into_iter().map(comparable).collect(),
        _ => {
            known(&arguments)?;
            arguments
        }
    };
    match function {
        Function::Json(function) => return Ok(eval_json_function(function, arguments)?),
        Function::Postgres(function) => {
            let done = eval_postgres_function(function, &arguments);
            return done.map_err(|error| of_domain(error, &arguments));
        }
        Function::AllDifferent => return all_different(&arguments),
        Function::Same => return same(&arguments),
        Function::In => return is_in(arguments),
        Function::IsLike(kind) => return is_like(kind, arguments),
        Function::Trim(spec) => return trim(spec, &arguments),
        Function::Slice => return slice(arguments),
        Function::Operator(operator) => return Ok(eval_cypher_operator(operator, arguments)?),
        Function::Cypher(function) => return Ok(eval_cypher_function(function, &arguments)?),
        Function::Shown(what) => return shown(what, &arguments),
        Function::Walk => return walk(&arguments),
        _ => {}
    }
    let mut arguments = arguments.into_iter();
    match (arguments.next(), arguments.next()) {
        (Some(one), None) => unary(function, one),
        (Some(one), Some(other)) => binary(function, one, other),
        (None, _) => Err(INVALID),
    }
}

/// What `function` makes of the array of `entries` and a number, `None` where that takes all of
/// them or is for [`apply`] to say.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the functions not named here look at every entry"
)]
pub(super) fn of_array(
    function: PostgresFunction,
    entries: &[Value],
    number: i128,
) -> Option<Value> {
    match function {
        PostgresFunction::Element => {
            let place = usize::try_from(number.checked_sub(1)?);
            let entry = place.ok().and_then(|place| entries.get(place));
            let is_plain = |entry: &&Value| !matches!(entry, Value::List(_) | Value::Extension(_));
            entry.map_or(Some(Value::Null), |entry| {
                Some(entry).filter(is_plain).cloned()
            })
        }
        PostgresFunction::ArrayLength | PostgresFunction::ArrayUpper
            if number == 1 && !entries.is_empty() =>
        {
            i32::try_from(entries.len()).ok().map(Value::Int32)
        }
        _ => None,
    }
}

/// What `function` makes of `arguments` where the clocks are set to `zone`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the functions not named here do not go by clocks"
)]
pub(in crate::run) fn local(
    zone: &SessionZone,
    function: Function,
    arguments: Vec<Value>,
) -> Result<Value, Fault> {
    match function {
        Function::Json(function) => {
            known(&arguments)?;
            Ok(zone.json(function, arguments)?)
        }
        // They go by no clock.
        Function::Postgres(PostgresFunction::Present | PostgresFunction::Keeping) => {
            apply(function, arguments)
        }
        Function::Postgres(function) => {
            known(&arguments)?;
            Ok(zone.function(function, arguments)?)
        }
        Function::Binary(op) => {
            known(&arguments)?;
            let [left, right] = <[Value; 2]>::try_from(arguments).map_err(|_| INVALID)?;
            Ok(zone.combine(left, op, right)?)
        }
        function => apply(function, arguments),
    }
}

/// Why there is no value of `arguments`, by the name of the domain and that of its rule if
/// it is one of these that they do not keep to: they are the value, the name of the domain,
/// and those of its rules with what these say.
fn of_domain(error: ExprEvaluationError, arguments: &[Value]) -> Fault {
    let (is_empty, called) = match (&error, arguments) {
        (ExprEvaluationError::NullInDomain, [_, of, ..]) => (true, of),
        (ExprEvaluationError::OutsideDomain, [_, of, ..]) => (false, of),
        _ => return error.into(),
    };
    let Value::Text(domain) = called else {
        return error.into();
    };
    if is_empty {
        return Fault::Domain(domain.clone(), None);
    }
    let [_, _, Value::List(names), Value::List(said)] = arguments else {
        return error.into();
    };
    let mut rules = names.iter().zip(said);
    let broken = rules.find_map(|rule| {
        if let (Value::Text(name), Value::Bool(false)) = rule {
            Some(name.clone())
        } else {
            None
        }
    });
    broken.map_or_else(
        || error.into(),
        |rule| Fault::Domain(domain.clone(), Some(rule)),
    )
}

/// `value`, or if it is the id of a new vertex, a number that is the id of no other one, new
/// or not: which it is to be is not known yet, and that it is the same is.
pub(in crate::run) fn comparable(value: Value) -> Value {
    match Element::of(&value) {
        Some(Element::Id(vertex)) => Value::Uint64(vertex.to_bits()),
        _ => value,
    }
}

/// Refuses `values` if one is the id of a new vertex: nothing can be told by
/// it before the query is over.
pub(in crate::run) fn known(values: &[Value]) -> Result<(), Fault> {
    let is_known = |value| !matches!(Element::of(value), Some(Element::Id(_)));
    let are_known = values.iter().all(is_known);
    are_known.then_some(()).ok_or(Fault::NoId)
}

/// What `function` makes of `value`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the functions not named here are looked up further on"
)]
fn unary(function: Function, value: Value) -> Result<Value, Fault> {
    match function {
        Function::IsNull => return Ok(Value::Bool(value == Value::Null)),
        Function::IsTruth(wanted) => {
            let is = match scalar::truthy(value)? {
                Some(true) => TruthValue::True,
                Some(false) => TruthValue::False,
                None => TruthValue::Unknown,
            };
            return Ok(Value::Bool(is == wanted));
        }
        _ if value == Value::Null => return Ok(Value::Null),
        _ => {}
    }
    Ok(match function {
        Function::Made(constructor) => constructor.make(value)?,
        Function::Not => scalar::eval_not_expr(value)?,
        Function::Unary(op) => scalar::eval_unary_expr(op, value)?,
        Function::Abs => scalar::eval_abs_expr(value)?,
        Function::Floor => scalar::eval_floor_expr(value)?,
        Function::Ceil => scalar::eval_ceil_expr(value)?,
        Function::Sqrt => scalar::eval_sqrt_expr(value)?,
        Function::Exp => scalar::eval_exp_expr(value)?,
        Function::Ln => scalar::eval_ln_expr(value)?,
        Function::Log10 => scalar::eval_log10_expr(value)?,
        Function::Sin => scalar::eval_sin_expr(value)?,
        Function::Cos => scalar::eval_cos_expr(value)?,
        Function::Tan => scalar::eval_tan_expr(value)?,
        Function::Asin => scalar::eval_asin_expr(value)?,
        Function::Acos => scalar::eval_acos_expr(value)?,
        Function::Atan => scalar::eval_atan_expr(value)?,
        Function::Sinh => scalar::eval_sinh_expr(value)?,
        Function::Cosh => scalar::eval_cosh_expr(value)?,
        Function::Tanh => scalar::eval_tanh_expr(value)?,
        Function::Cot => scalar::eval_cot_expr(value)?,
        Function::Degrees => scalar::eval_degrees_expr(value)?,
        Function::Radians => scalar::eval_radians_expr(value)?,
        _ => return of_one(function, &value),
    })
}

/// What `function`, of a text, a list or a part of the graph, makes of
/// `value`, which is not NULL.
fn of_one(function: Function, value: &Value) -> Result<Value, Fault> {
    match (function, value, Element::of(value)) {
        (Function::Upper, Value::Text(text), _) => Ok(Value::Text(text.to_uppercase())),
        (Function::Lower, Value::Text(text), _) => Ok(Value::Text(text.to_lowercase())),
        (Function::CharLength, Value::Text(text), _) => count(text.chars().count()),
        (Function::ByteLength, Value::Text(text), _) => count(text.len()),
        (Function::ByteLength, Value::Bytes(bytes), _) => count(bytes.len()),
        (Function::Cardinality, Value::List(entries), _) => count(entries.len()),
        (Function::Cardinality, Value::Record(fields), _) => count(fields.len()),
        (Function::Normalize(form), Value::Text(text), _) => Ok(Value::Text(normal(form, text))),
        (Function::IsNormalized(form), Value::Text(text), _) => {
            Ok(Value::Bool(normal(form, text) == *text))
        }
        (Function::PathLength, _, Some(Element::Walk(walk))) => count(walk.len()),
        (Function::Elements, _, Some(Element::Walk(walk))) => Ok(Value::List(walk.elements())),
        (Function::Nodes, _, Some(Element::Walk(walk))) => {
            let nodes = walk.vertices().map(Element::Node);
            Ok(Value::List(nodes.map(Element::into_value).collect()))
        }
        (Function::Edges, _, Some(Element::Walk(walk))) => {
            let edges = walk.edges().map(Element::Edge);
            Ok(Value::List(edges.map(Element::into_value).collect()))
        }
        (Function::Source, _, Some(Element::Edge(edge))) => {
            Ok(Element::Node(edge.from()).into_value())
        }
        (Function::Destination, _, Some(Element::Edge(edge))) => {
            Ok(Element::Node(edge.to()).into_value())
        }
        (Function::ElementId, _, Some(Element::Node(vertex))) if is_new(*vertex) => {
            Ok(Element::Id(*vertex).into_value())
        }
        (Function::ElementId, _, Some(Element::Node(vertex))) => {
            Ok(Value::Uint64(vertex.to_bits()))
        }
        (Function::VertexOf, id, _) => {
            Ok(vertex(id)?.map_or(Value::Null, |vertex| Element::Node(vertex).into_value()))
        }
        (Function::IsDirected, _, Some(Element::Edge(_))) => Ok(Value::Bool(true)),
        _ => Err(INVALID),
    }
}

/// What `function` makes of `one` and `other`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the functions not named here do not take two operands"
)]
fn binary(function: Function, one: Value, other: Value) -> Result<Value, Fault> {
    Ok(match function {
        Function::Binary(op) => scalar::eval_binary_expr(one, op, other)?,
        Function::Between(qualifier) => duration_between(&one, &other, qualifier)?,
        Function::Compare(op) => scalar::eval_compare_expr(one, op, other)?,
        // What does not compare is not so either.
        Function::Meets(op) => {
            scalar::eval_compare_expr(one, op, other).unwrap_or(Value::Bool(false))
        }
        Function::Xor => scalar::eval_xor_expr(one, other)?,
        Function::Concat => scalar::eval_concat_expr(one, other)?,
        Function::Log => scalar::eval_log_expr(one, other)?,
        Function::Mod => scalar::eval_mod_expr(one, other)?,
        Function::Power => scalar::eval_power_expr(one, other)?,
        Function::Matches => {
            let is = scalar::eval_compare_expr(one, CmpOp::Eq, other);
            Value::Bool(is == Ok(Value::Bool(true)))
        }
        Function::NullIf => {
            let is = scalar::eval_compare_expr(one.clone(), CmpOp::Eq, other)?;
            if is == Value::Bool(true) {
                Value::Null
            } else {
                one
            }
        }
        _ if one == Value::Null || other == Value::Null => Value::Null,
        Function::Shorten => shorten(one, &other)?,
        Function::Entry => {
            let entries = match (one, &other) {
                (Value::List(entries), _) => entries,
                (Value::Record(fields), Value::Text(name)) => {
                    let mut named = fields.into_iter().filter(|(own, _)| own == name);
                    return Ok(named.next().map_or(Value::Null, |(_, value)| value));
                }
                _ => return Err(INVALID),
            };
            let at = other.as_i128().ok_or(INVALID)?;
            let at = usize::try_from(from_start(entries.len(), at)).ok();
            let entry = at.and_then(|at| entries.into_iter().nth(at));
            entry.unwrap_or(Value::Null)
        }
        Function::IsSource | Function::IsDestination => {
            let (Some(node), Some(Element::Edge(edge))) = (
                Element::of(&one).and_then(Element::vertex),
                Element::of(&other),
            ) else {
                return Err(INVALID);
            };
            let end = if function == Function::IsSource {
                edge.from()
            } else {
                edge.to()
            };
            Value::Bool(node == end)
        }
        Function::Left | Function::Right => part(function, &one, &other)?,
        _ => return Err(INVALID),
    })
}

/// The vertex whose `ELEMENT_ID` equals `id`, if there can be one.
pub(crate) fn vertex(id: &Value) -> Result<Option<GlobalVertexId>, Fault> {
    if let Some(Element::Id(vertex)) = Element::of(id) {
        return Ok(Some(*vertex));
    }
    // As the id of any vertex would be: this is a fault where that is one.
    if scalar::eval_compare_expr(Value::Uint64(0), CmpOp::Eq, id.clone())? == Value::Null {
        return Ok(None);
    }
    let whole = ValueType::Uint64 {
        keyword: Keyword::new("UINT64"),
    };
    let Ok(number @ Value::Uint64(bits)) = eval_cast_expr(id.clone(), &whole) else {
        return Ok(None);
    };
    let is_whole = is_equal(&number, id)?;
    let vertex = GlobalVertexId::from_bits(bits).filter(|_| is_whole);
    Ok(vertex.filter(|vertex| vertex.vgp().is_one()))
}

/// `value` as `target`.
pub(in crate::run) fn cast(value: Value, target: &ValueType) -> Result<Value, Fault> {
    Ok(eval_cast_expr(value, target)?)
}

/// `length`, as a value.
fn count(length: usize) -> Result<Value, Fault> {
    let length = i64::try_from(length).map_err(|_| ExprEvaluationError::NumericOverflow)?;
    Ok(Value::Int64(length))
}

/// Whether `one` equals `other`.
fn is_equal(one: &Value, other: &Value) -> Result<bool, Fault> {
    let is = scalar::eval_compare_expr(one.clone(), CmpOp::Eq, other.clone())?;
    Ok(is == Value::Bool(true))
}

/// Whether no two of `values` are equal.
fn all_different(values: &[Value]) -> Result<Value, Fault> {
    if values.contains(&Value::Null) {
        return Ok(Value::Null);
    }
    let mut rest = values;
    while let Some((first, after)) = rest.split_first() {
        for other in after {
            if is_equal(first, other)? {
                return Ok(Value::Bool(false));
            }
        }
        rest = after;
    }
    Ok(Value::Bool(true))
}

/// Whether `values` are all equal.
fn same(values: &[Value]) -> Result<Value, Fault> {
    if values.contains(&Value::Null) {
        return Ok(Value::Null);
    }
    let mut pairs = values.iter().zip(values.iter().skip(1));
    let first = pairs.find_map(|(one, next)| match is_equal(one, next) {
        Ok(true) => None,
        Ok(false) => Some(Ok(Value::Bool(false))),
        Err(fault) => Some(Err(fault)),
    });
    first.unwrap_or(Ok(Value::Bool(true)))
}

/// Whether the first of `values` is equal to one of the others; unknown when
/// it is to none, and to one it is not known.
fn is_in(values: Vec<Value>) -> Result<Value, Fault> {
    let mut values = values.into_iter();
    let one = values.next().ok_or(INVALID)?;
    let mut answer = Value::Bool(false);
    for other in values {
        let is_equal = scalar::eval_compare_expr(one.clone(), CmpOp::Eq, other)?;
        if is_equal == Value::Bool(true) {
            return Ok(is_equal);
        }
        if is_equal != Value::Bool(false) {
            answer = is_equal;
        }
    }
    Ok(answer)
}

/// Whether as many of `each` hold as `quantifier` wants, which may be unknown
/// where one of them is. Those after the one that settles it are not looked
/// at.
pub(in crate::run) fn so_many(
    quantifier: ListQuantifier,
    each: impl Iterator<Item = Result<Option<bool>, Fault>>,
) -> Result<Value, Fault> {
    let (mut held, mut unknown) = (0_usize, 0_usize);
    for holds in each {
        match holds? {
            Some(true) => held = held.saturating_add(1),
            Some(false) if quantifier == ListQuantifier::All => return Ok(Value::Bool(false)),
            Some(false) => {}
            None => unknown = unknown.saturating_add(1),
        }
        match (quantifier, held) {
            (ListQuantifier::Any, 1) => return Ok(Value::Bool(true)),
            (ListQuantifier::None, 1) | (ListQuantifier::Single, 2) => {
                return Ok(Value::Bool(false));
            }
            _ => {}
        }
    }
    if unknown > 0 {
        return Ok(Value::Null);
    }
    Ok(Value::Bool(match quantifier {
        ListQuantifier::All | ListQuantifier::None => true,
        ListQuantifier::Any => false,
        ListQuantifier::Single => held == 1,
    }))
}

/// Whether the first of `values` is like the second in the way of `kind`, the
/// third its escape character.
fn is_like(kind: StringPredicateKind, values: Vec<Value>) -> Result<Value, Fault> {
    let mut values = values.into_iter();
    let (Some(text), Some(pattern)) = (values.next(), values.next()) else {
        return Err(INVALID);
    };
    let escape = values.next();
    Ok(scalar::eval_string_predicate_expr(
        text, kind, pattern, escape,
    )?)
}

/// The first or the last characters of `text`, `length` of them.
fn part(function: Function, text: &Value, length: &Value) -> Result<Value, Fault> {
    let length = length
        .as_i128()
        .and_then(|length| usize::try_from(length).ok());
    let (Value::Text(text), Some(length)) = (text, length) else {
        return Err(INVALID);
    };
    let skipped = if function == Function::Left {
        0
    } else {
        text.chars().count().saturating_sub(length)
    };
    Ok(Value::Text(
        text.chars().skip(skipped).take(length).collect(),
    ))
}

/// `text` in the normal form `form`.
fn normal(form: NormalForm, text: &str) -> String {
    match form {
        NormalForm::NFC => text.nfc().collect(),
        NormalForm::NFD => text.nfd().collect(),
        NormalForm::NFKC => text.nfkc().collect(),
        NormalForm::NFKD => text.nfkd().collect(),
    }
}

/// `list` without so many of its last entries as `count` says, which must be there.
fn shorten(list: Value, count: &Value) -> Result<Value, Fault> {
    let count = count
        .as_i128()
        .and_then(|count| usize::try_from(count).ok());
    let (Value::List(mut entries), Some(count)) = (list, count) else {
        return Err(INVALID);
    };
    let left = entries.len().checked_sub(count).ok_or(INVALID)?;
    entries.truncate(left);
    Ok(Value::List(entries))
}

/// The place `at` of `length`, counted from the end if it is negative.
fn from_start(length: usize, at: i128) -> i128 {
    let length = i128::try_from(length).unwrap_or(i128::MAX);
    if at < 0 {
        length.saturating_add(at)
    } else {
        at
    }
}

/// The entries of the first of `arguments`, a list, from the second to before
/// the third, as far as they are there.
fn slice(arguments: Vec<Value>) -> Result<Value, Fault> {
    if arguments.contains(&Value::Null) {
        return Ok(Value::Null);
    }
    let Ok([Value::List(entries), from, to]) = <[Value; 3]>::try_from(arguments) else {
        return Err(INVALID);
    };
    let place = |end: &Value| {
        let end = from_start(entries.len(), end.as_i128()?).max(0);
        Some(usize::try_from(end).unwrap_or(usize::MAX))
    };
    let (from, to) = place(&from).zip(place(&to)).ok_or(INVALID)?;
    let some = entries.into_iter().take(to).skip(from);
    Ok(Value::List(some.collect()))
}

/// The walk that `arguments` make up: vertices and edges by turns, each edge at
/// the vertex before it. For an edge there can be a list of several, whose
/// vertices go without saying.
fn walk(arguments: &[Value]) -> Result<Value, Fault> {
    if arguments.contains(&Value::Null) {
        return Ok(Value::Null);
    }
    let (first, rest) = arguments.split_first().ok_or(INVALID)?;
    let Some(Element::Node(start)) = Element::of(first) else {
        return Err(INVALID);
    };
    let mut walk = Walk::at(*start);
    for part in rest {
        let edges = match (part, Element::of(part)) {
            (_, Some(Element::Node(vertex))) if *vertex == walk.end() => continue,
            (Value::List(edges), _) => edges.as_slice(),
            _ => std::slice::from_ref(part),
        };
        for edge in edges {
            let Some(Element::Edge(edge)) = Element::of(edge) else {
                return Err(INVALID);
            };
            walk = walk.then(*edge).ok_or(INVALID)?;
        }
    }
    Ok(Element::Walk(Arc::new(walk)).into_value())
}

/// `bytes` without those of `others` at the ends that `spec` names.
fn trim_bytes<'a>(spec: TrimSpec, mut bytes: &'a [u8], others: &[u8]) -> &'a [u8] {
    if spec != TrimSpec::Trailing {
        let first = bytes.iter().position(|byte| !others.contains(byte));
        bytes = first
            .and_then(|first| bytes.get(first..))
            .unwrap_or_default();
    }
    if spec != TrimSpec::Leading {
        let last = bytes.iter().rposition(|byte| !others.contains(byte));
        bytes = last.and_then(|last| bytes.get(..=last)).unwrap_or_default();
    }
    bytes
}

/// The first of `arguments` without the characters or bytes of the second, or
/// spaces, at the ends that `spec` names.
fn trim(spec: TrimSpec, arguments: &[Value]) -> Result<Value, Fault> {
    if arguments.contains(&Value::Null) {
        return Ok(Value::Null);
    }
    let (text, characters) = match arguments {
        [Value::Bytes(bytes), Value::Bytes(others)] => {
            return Ok(Value::Bytes(trim_bytes(spec, bytes, others).to_vec()));
        }
        [Value::Text(text)] => (text, " "),
        [Value::Text(text), Value::Text(characters)] => (text, characters.as_str()),
        _ => return Err(INVALID),
    };
    let is_trimmed = |character: char| characters.contains(character);
    let trimmed = match spec {
        TrimSpec::Leading => text.trim_start_matches(is_trimmed),
        TrimSpec::Trailing => text.trim_end_matches(is_trimmed),
        TrimSpec::Both => text.trim_matches(is_trimmed),
    };
    Ok(Value::Text(trimmed.to_owned()))
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use leaph_gql::Value;
    use oleaph_graph::{GlobalVertexId, Vgp};

    use super::{of_one, vertex};
    use crate::plan::expr::Function;
    use crate::row::element::Element;
    use crate::run::facts::changed::new_vertex;

    #[test]
    fn an_id_names_a_vertex_only_where_a_partition_may_be() {
        let last = Vgp::COUNT - 1;
        for (partition, is_one) in [(0, true), (last, true), (Vgp::COUNT, false)] {
            let of = GlobalVertexId::new(Vgp::new(partition), NodeId::new(7));
            let named = vertex(&Value::Uint64(of.to_bits())).unwrap();
            assert_eq!(named, is_one.then_some(of), "in {partition}");
        }
    }

    #[test]
    fn the_id_of_a_vertex_is_a_number_once_it_has_a_place() {
        let here = GlobalVertexId::new(Vgp::new(0), NodeId::new(7));
        let new = new_vertex(0).unwrap();
        let id = |of| of_one(Function::ElementId, &Element::Node(of).into_value()).unwrap();
        assert_eq!(id(here), Value::Uint64(here.to_bits()));
        assert_eq!(id(new), Element::Id(new).into_value(), "of none yet");
    }
}
