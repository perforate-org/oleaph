//! Names and expressions in the words of `PostgreSQL`.

pub(crate) mod condition;
pub(crate) mod granted;

use leaph_gql::ast::{BinaryOp, Expr, ExprKind, UnaryOp};
use leaph_gql::format::{FormatOptions, format_expr};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::spelling::write;
use leaph_gql_eval::postgres::eval_postgres_function;
use oleaph_gql::Value;

use crate::kind::Kind;
use crate::scalar::Scalar;

/// What the columns of an edge are called that say its ends.
pub(crate) const ENDS: [&str; 2] = ["src", "dst"];

/// How a definition is worded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Naming {
    /// With the schema of a table that is found without it, and brackets
    /// around all that is computed.
    Whole,
    /// As people write it.
    Short,
}

/// `name` as a statement has to have it.
pub(crate) fn quoted(name: &str) -> String {
    let name = Value::Text(name.to_owned());
    match eval_postgres_function(PostgresFunction::QuoteIdent, &[name]) {
        Ok(Value::Text(quoted)) => quoted,
        // It takes any text.
        _ => String::new(),
    }
}

/// `text` as a constant.
pub(crate) fn literal(text: &str) -> String {
    let quote = text.replace('\'', "''");
    if text.contains('\\') {
        format!(" E'{}'", quote.replace('\\', "\\\\"))
    } else {
        format!("'{quote}'")
    }
}

/// `value` with its `sign`, if it is a number: one that would not be read as the
/// same without its type has that beside it.
fn number(sign: &str, value: &Value) -> Option<String> {
    let number = value.is_numeric().then(|| value.to_string())?;
    let read = if number.contains('.') {
        "numeric"
    } else if number.parse::<i32>().is_ok() {
        "integer"
    } else {
        "bigint"
    };
    let is_plain = sign.is_empty() && read != "bigint";
    Some(if is_plain {
        number
    } else {
        format!("'{sign}{number}'::{read}")
    })
}

/// `text` as a constant of `kind`, or as a text when that is not known.
fn typed(text: &str, kind: Option<Kind>) -> String {
    let settled = kind.and_then(|kind| kind.settled(text));
    let text = settled.as_deref().unwrap_or(text);
    let is_plain = |more: &str| {
        text.starts_with(|first: char| first.is_ascii_digit())
            && text.contains(more)
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'.')
    };
    let one = kind.filter(|kind| kind.element().is_none());
    match (one.map(Kind::scalar), text) {
        (Some(Scalar::Bool), "t") => "true".to_owned(),
        (Some(Scalar::Bool), "f") => "false".to_owned(),
        // Without a point it would be read as an integer.
        (Some(Scalar::Int4), text) if is_plain("") => text.to_owned(),
        (Some(Scalar::Numeric), text) if is_plain(".") => text.to_owned(),
        (_, text) => {
            let spoken = kind.map_or_else(|| "text".to_owned(), Kind::spoken);
            format!("{}::{spoken}", literal(text))
        }
    }
}

/// What `expression` is, whose value is to be of `kind` when that is known.
/// What `PostgreSQL` has no words for is said in GQL.
pub(crate) fn expression(expression: &Expr, kind: Option<Kind>) -> String {
    said(expression, kind).unwrap_or_else(|| {
        let said = format_expr(expression, &FormatOptions::default());
        said.unwrap_or_default()
    })
}

/// What `expression`, `written` so in SQL, is that a column of `kind` has where
/// a row says nothing.
pub(crate) fn default(expression: &Expr, written: &str, kind: Kind) -> String {
    said(expression, Some(kind)).unwrap_or_else(|| {
        let text = quote(written);
        text.map_or_else(|| called(written), |text| typed(&text, Some(kind)))
    })
}

/// What a function takes of `kind`, which a statement has as `spoken`, where a call says
/// nothing and it is `written` so in SQL.
pub(crate) fn told(written: &str, spoken: &str, kind: Kind) -> String {
    let bare = || {
        if written.eq_ignore_ascii_case("null") {
            format!("NULL::{spoken}")
        } else if ["true", "false"].contains(&&*written.to_ascii_lowercase()) {
            written.to_ascii_lowercase()
        } else {
            called(written)
        }
    };
    quote(written).map_or_else(bare, |text| {
        let text = kind.settled(&text).unwrap_or(text);
        format!("{}::{spoken}", literal(&text))
    })
}

/// The text that `written` is the quote of, if it is one.
fn quote(written: &str) -> Option<String> {
    let quoted = written.strip_prefix('\'')?.strip_suffix('\'')?;
    let is_one = !quoted.replace("''", "").contains('\'');
    is_one.then(|| quoted.replace("''", "'"))
}

/// `written` as a definition has it: a function that is called with nothing in
/// small letters, and what tells the time without being called in large ones.
fn called(written: &str) -> String {
    let (name, rest) = written.split_at(written.find('(').unwrap_or(written.len()));
    let is_name = name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    match rest {
        "" if is_name => name.to_ascii_uppercase(),
        "()" if is_name => written.to_ascii_lowercase(),
        _ => written.to_owned(),
    }
}

/// The same where the column has labels, or arrays of them, of the type that is
/// `spoken` so; `None` when there is no saying it.
pub(crate) fn labelled(expression: &Expr, spoken: &str) -> Option<String> {
    let value = constant(expression)?;
    Some(if value == Value::Null {
        format!("NULL::{spoken}")
    } else {
        format!("{}::{spoken}", literal(&write(&value)?))
    })
}

/// The value that `expression` says, if it only says one.
#[expect(clippy::wildcard_enum_match_arm, reason = "nothing else is a constant")]
fn constant(expression: &Expr) -> Option<Value> {
    Some(match &expression.kind {
        ExprKind::Literal(value) => value.clone(),
        ExprKind::ListLiteral(each) => {
            Value::List(each.iter().map(constant).collect::<Option<_>>()?)
        }
        _ => return None,
    })
}

/// Whether an integer is of `kind`.
fn is_integer(kind: Kind) -> bool {
    [Scalar::Int2, Scalar::Int4, Scalar::Int8]
        .map(Kind::one)
        .contains(&kind)
}

/// `expression`, whose value is to be of `kind` when that is known.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "whatever is not here is said as it was written"
)]
fn said(expression: &Expr, kind: Option<Kind>) -> Option<String> {
    Some(match &expression.kind {
        ExprKind::Paren(inner) => said(inner, kind)?,
        ExprKind::Literal(Value::Null) => {
            let spoken = kind.map_or_else(|| "text".to_owned(), Kind::spoken);
            format!("NULL::{spoken}")
        }
        ExprKind::Literal(Value::Bool(value)) => value.to_string(),
        ExprKind::Literal(Value::Text(text)) => typed(text, kind),
        ExprKind::Literal(value) => number("", value)?,
        ExprKind::UnaryOp {
            op: UnaryOp::Neg,
            expr,
        } => match &expr.kind {
            ExprKind::Literal(value) => number("-", value)?,
            _ => format!("(- {})", said(expr, kind)?),
        },
        ExprKind::BinaryOp { left, op, right } => {
            let op = match op {
                BinaryOp::Add => '+',
                BinaryOp::Sub => '-',
                BinaryOp::Mul => '*',
                BinaryOp::Div => '/',
            };
            format!("({} {op} {})", said(left, None)?, said(right, None)?)
        }
        ExprKind::Concat(left, right) => {
            format!("({} || {})", said(left, None)?, said(right, None)?)
        }
        ExprKind::ListLiteral(each) if !each.is_empty() => {
            let of = kind.and_then(Kind::element);
            let each = each.iter().map(|one| said(one, of));
            format!("ARRAY[{}]", each.collect::<Option<Vec<_>>>()?.join(", "))
        }
        ExprKind::Cast { expr, target } => {
            let target = Kind::of(target);
            match &expr.kind {
                // An integer that is made of others has to have room in its type:
                // SQL says that nowhere.
                ExprKind::BinaryOp { .. } | ExprKind::UnaryOp { .. } if is_integer(target) => {
                    said(expr, None)?
                }
                ExprKind::ListLiteral(each) if each.is_empty() => {
                    format!("ARRAY[]::{}", target.spoken())
                }
                ExprKind::Literal(Value::Text(_)) => said(expr, Some(target))?,
                _ => format!("({})::{}", said(expr, None)?, target.full()),
            }
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use leaph_gql::parser::parse_expr;

    use super::{default, expression, literal, quoted};
    use crate::kind::Kind;
    use crate::scalar::Scalar;

    #[test]
    fn a_name_is_quoted_that_would_be_read_as_another() {
        for (name, whole) in [
            ("person", "person"),
            ("Person", "\"Person\""),
            ("select", "\"select\""),
            ("a\"b", "\"a\"\"b\""),
        ] {
            assert_eq!(quoted(name), whole);
        }
        assert_eq!(literal("it's"), "'it''s'");
        assert_eq!(literal("a\\b"), " E'a\\\\b'");
    }

    #[test]
    fn a_default_is_said_as_postgresql_does() {
        for (text, scalar, whole) in [
            ("5", Scalar::Int8, "5"),
            ("-5", Scalar::Int4, "'-5'::integer"),
            ("-1.5", Scalar::Numeric, "'-1.5'::numeric"),
            ("TRUE", Scalar::Bool, "true"),
            ("'x'", Scalar::Text, "'x'::text"),
            ("'x'", Scalar::Varchar, "'x'::character varying"),
            ("NULL", Scalar::Text, "NULL::text"),
            ("(1 + 2) * 3", Scalar::Int4, "((1 + 2) * 3)"),
            (
                "CAST(CAST(1 + 2 AS INT32) * 3 AS INT32)",
                Scalar::Int4,
                "((1 + 2) * 3)",
            ),
            ("CAST(1 + 2 AS STRING)", Scalar::Text, "((1 + 2))::text"),
            ("'a' || 'b'", Scalar::Text, "('a'::text || 'b'::text)"),
            (
                "CAST('2020-01-02' AS DATE)",
                Scalar::Date,
                "'2020-01-02'::date",
            ),
            ("CAST('1' AS BOOL)", Scalar::Bool, "true"),
            ("'false'", Scalar::Bool, "false"),
            ("'007'", Scalar::Int4, "7"),
            ("'-3'", Scalar::Int4, "'-3'::integer"),
            ("'3'", Scalar::Int2, "'3'::smallint"),
            ("'1.50'", Scalar::Numeric, "1.50"),
            ("'2'", Scalar::Numeric, "'2'::numeric"),
            ("9999999999", Scalar::Int8, "'9999999999'::bigint"),
            ("-9999999999", Scalar::Int8, "'-9999999999'::bigint"),
            ("CAST(5 AS STRING)", Scalar::Text, "(5)::text"),
            ("[1, 2]", Scalar::Int4, "ARRAY[1, 2]"),
            (
                "CAST([1] AS LIST<INT32>)",
                Scalar::Int4,
                "(ARRAY[1])::integer[]",
            ),
            (
                "CAST([] AS LIST<INT32>)",
                Scalar::Int4,
                "ARRAY[]::integer[]",
            ),
            ("[]", Scalar::Int4, "[]"),
            (
                "CAST('P1D' AS DURATION)",
                Scalar::Interval,
                "'1 day'::interval",
            ),
            (
                "'2020-01-02 00:00:00'",
                Scalar::TimestampTz,
                "'2020-01-02 00:00:00+00'::timestamp with time zone",
            ),
        ] {
            let parsed = parse_expr(text).unwrap();
            let said = expression(&parsed, Some(Kind::one(scalar)));
            assert_eq!(said, whole, "{text}");
        }
    }
    #[test]
    fn a_default_that_is_no_constant_is_said_as_written() {
        let elsewhere = parse_expr("UPPER('x')").unwrap();
        for (written, whole) in [
            ("NOW()", "now()"),
            ("current_date", "CURRENT_DATE"),
            ("upper('x')", "upper('x')"),
            ("upper('X') || ''", "upper('X') || ''"),
            ("now() + '1 day'", "now() + '1 day'"),
            ("'{a,b}'", "'{a,b}'::text"),
            ("'it''s'", "'it''s'::text"),
            ("'a' || upper('b')", "'a' || upper('b')"),
            ("lower ('X')", "lower ('X')"),
            ("n + 1", "n + 1"),
            ("App.Now()", "App.Now()"),
        ] {
            assert_eq!(default(&elsewhere, written, Kind::one(Scalar::Text)), whole);
        }
    }
}
