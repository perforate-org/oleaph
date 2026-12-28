//! Names and expressions in the words of `PostgreSQL`.

pub(crate) mod condition;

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

/// What `expression` is, if it reads the clock.
#[expect(clippy::wildcard_enum_match_arm, reason = "only these read the clock")]
const fn clock(expression: &Expr) -> Option<Scalar> {
    Some(match &expression.kind {
        ExprKind::CurrentTimestamp => Scalar::TimestampTz,
        ExprKind::CurrentDate => Scalar::Date,
        ExprKind::CurrentLocalTimestamp => Scalar::Timestamp,
        ExprKind::ZonedDatetimeFunction(arguments) if arguments.is_empty() => Scalar::TimestampTz,
        ExprKind::DateFunction(arguments) if arguments.is_empty() => Scalar::Date,
        ExprKind::LocalDatetimeFunction(arguments) if arguments.is_empty() => Scalar::Timestamp,
        _ => return None,
    })
}

/// `expression`, whose value is to be of `kind` when that is known.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "whatever is not here is said in GQL"
)]
fn said(expression: &Expr, kind: Option<Kind>) -> Option<String> {
    let of_kind = |text: &str| {
        let kind = kind.map_or_else(|| "text".to_owned(), Kind::spoken);
        format!("{}::{kind}", literal(text))
    };
    Some(match &expression.kind {
        ExprKind::Paren(inner) => said(inner, kind)?,
        ExprKind::Literal(Value::Null) => {
            let kind = kind.map_or_else(|| "text".to_owned(), Kind::spoken);
            format!("NULL::{kind}")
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
                _ if clock(expr).is_some_and(|own| Kind::one(own) == target) => said(expr, None)?,
                _ => format!("({})::{}", said(expr, None)?, target.full()),
            }
        }
        _ => match clock(expression)? {
            Scalar::Date => "CURRENT_DATE",
            Scalar::Timestamp => "LOCALTIMESTAMP",
            _ => "now()",
        }
        .to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use leaph_gql::parser::parse_expr;

    use super::{expression, literal, quoted};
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
            ("CURRENT_TIMESTAMP", Scalar::TimestampTz, "now()"),
            (
                "CAST(CURRENT_TIMESTAMP AS TIMESTAMP WITH TIME ZONE)",
                Scalar::TimestampTz,
                "now()",
            ),
            (
                "CAST(CURRENT_TIMESTAMP AS DATE)",
                Scalar::Date,
                "(now())::date",
            ),
            ("CURRENT_DATE", Scalar::Date, "CURRENT_DATE"),
            ("CAST(CURRENT_DATE AS DATE)", Scalar::Date, "CURRENT_DATE"),
            ("DATE()", Scalar::Date, "CURRENT_DATE"),
            ("DATE('2020-01-02')", Scalar::Date, "DATE('2020-01-02')"),
            ("LOCAL_TIMESTAMP", Scalar::Timestamp, "LOCALTIMESTAMP"),
            ("LOCAL_DATETIME()", Scalar::Timestamp, "LOCALTIMESTAMP"),
            (
                "LOCAL_DATETIME('2020-01-02')",
                Scalar::Timestamp,
                "LOCAL_DATETIME('2020-01-02')",
            ),
            ("ZONED_DATETIME()", Scalar::TimestampTz, "now()"),
            (
                "ZONED_DATETIME('2020-01-02')",
                Scalar::TimestampTz,
                "ZONED_DATETIME('2020-01-02')",
            ),
            ("upper('x')", Scalar::Text, "UPPER('x')"),
        ] {
            let parsed = parse_expr(text).unwrap();
            let said = expression(&parsed, Some(Kind::one(scalar)));
            assert_eq!(said, whole, "{text}");
        }
    }
}
