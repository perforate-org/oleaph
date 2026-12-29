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

impl Naming {
    /// What it says before the name of a table.
    pub(crate) const fn home(self) -> &'static str {
        match self {
            Self::Whole => "public.",
            Self::Short => "",
        }
    }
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

/// `value`, if it is a number.
fn number(value: &Value) -> Option<String> {
    value.is_numeric().then(|| value.to_string())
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
        if is_literal(written) {
            format!("{written}::{}", kind.spoken())
        } else {
            called(written)
        }
    })
}

/// Whether `written` is one quoted text.
fn is_literal(written: &str) -> bool {
    let quoted = written
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''));
    quoted.is_some_and(|text| !text.replace("''", "").contains('\''))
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

/// `expression`, whose value is to be of `kind` when that is known.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "whatever is not here is said as it was written"
)]
fn said(expression: &Expr, kind: Option<Kind>) -> Option<String> {
    let of_kind = |text: &str| {
        let spoken = kind.map_or_else(|| "text".to_owned(), Kind::spoken);
        let whole = kind.and_then(|kind| kind.settled(text));
        format!("{}::{spoken}", literal(whole.as_deref().unwrap_or(text)))
    };
    Some(match &expression.kind {
        ExprKind::Paren(inner) => said(inner, kind)?,
        ExprKind::Literal(Value::Null) => {
            let spoken = kind.map_or_else(|| "text".to_owned(), Kind::spoken);
            format!("NULL::{spoken}")
        }
        ExprKind::Literal(Value::Bool(value)) => value.to_string(),
        ExprKind::Literal(Value::Text(text)) => of_kind(text),
        ExprKind::Literal(value) => number(value)?,
        ExprKind::UnaryOp {
            op: UnaryOp::Neg,
            expr,
        } => match &expr.kind {
            ExprKind::Literal(value) => {
                let number = number(value)?;
                let read = if number.contains('.') {
                    "numeric"
                } else {
                    "integer"
                };
                format!("'-{number}'::{read}")
            }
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
        ExprKind::Cast { expr, target } => {
            let target = Kind::of(target);
            match &expr.kind {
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
            ("'a' || 'b'", Scalar::Text, "('a'::text || 'b'::text)"),
            (
                "CAST('2020-01-02' AS DATE)",
                Scalar::Date,
                "'2020-01-02'::date",
            ),
            ("CAST(5 AS STRING)", Scalar::Text, "(5)::text"),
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
