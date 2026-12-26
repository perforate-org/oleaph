//! Values as the texts that `PostgreSQL` writes for them.

use std::fmt::Write as _;

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::value::temporal::{format_date, format_time};
use leaph_sql::{interval, literal};
use oleaph_gql::{Value, store};

use super::{from_json, to_json};
use crate::kind::{Kind, Scalar};

/// `value` as `kind` has it.
///
/// One of another type is written as that type would have it: it is what
/// there is, and a client can tell.
pub(super) fn write(kind: Kind, value: &Value) -> String {
    match (kind, value) {
        (Kind::Many(_), Value::List(entries)) => {
            let entries = entries.iter().map(|entry| {
                if *entry == Value::Null {
                    "NULL".to_owned()
                } else {
                    quoted(&scalar(entry))
                }
            });
            format!("{{{}}}", entries.collect::<Vec<_>>().join(","))
        }
        (Kind::One(Scalar::Json | Scalar::Jsonb), value) => to_json(value),
        (_, value) => scalar(value),
    }
}

/// An entry of an array in quotes, if it wants any.
fn quoted(entry: &str) -> String {
    let is_plain =
        |letter: char| letter.is_alphanumeric() || matches!(letter, '-' | '+' | '.' | ':' | '_');
    let is_bare = !entry.is_empty() && entry.chars().all(is_plain);
    if is_bare && !entry.eq_ignore_ascii_case("null") {
        return entry.to_owned();
    }
    let mut quoted = String::from("\"");
    for letter in entry.chars() {
        if matches!(letter, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(letter);
    }
    quoted.push('"');
    quoted
}

/// `value` by itself, as its own type has it.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the rest are numbers, which are written as they are shown"
)]
fn scalar(value: &Value) -> String {
    match value {
        Value::Bool(is) => if *is { "t" } else { "f" }.to_owned(),
        Value::Float32(number) => float(f64::from(*number), &number.to_string()),
        Value::Float64(number) => float(*number, &number.to_string()),
        Value::Bytes(bytes) => bytes.iter().fold(String::from("\\x"), |mut hex, byte| {
            // Writing to a text does not fail.
            let _written = write!(hex, "{byte:02x}");
            hex
        }),
        Value::Date(days) => format_date(*days),
        Value::Time(nanos) | Value::LocalTime(nanos) => time(*nanos),
        Value::ZonedTime(nanos, offset) => format!("{}{}", time(*nanos), zone(*offset)),
        Value::LocalDateTime(seconds, nanos) => instant(*seconds, *nanos),
        Value::DateTime(seconds, nanos) | Value::ZonedDateTime(seconds, nanos, _) => {
            format!("{}+00", instant(*seconds, *nanos))
        }
        Value::Duration(months, nanos) => interval::write(*months, *nanos),
        Value::List(_) | Value::Record(_) => to_json(value),
        value => value.to_string(),
    }
}

/// `number`, which is `shown` in full, with an exponent where that is short.
fn float(number: f64, shown: &str) -> String {
    let size = number.abs();
    if number.is_nan() {
        "NaN".to_owned()
    } else if number.is_infinite() {
        if number.is_sign_positive() {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_owned()
    } else if size != 0.0 && !(1e-5..1e15).contains(&size) {
        let shortest = shown.parse::<f64>().unwrap_or(number);
        let short = format!("{shortest:e}");
        let (digits, exponent) = short.split_once('e').unwrap_or((&short, "0"));
        let (sign, exponent) = exponent
            .strip_prefix('-')
            .map_or(('+', exponent), |exponent| ('-', exponent));
        format!("{digits}e{sign}{exponent:0>2}")
    } else {
        shown.to_owned()
    }
}

/// A time of the day, down to a microsecond.
fn time(nanos: u64) -> String {
    format_time(nanos.saturating_sub(nanos.rem_euclid(1000)))
}

/// Seconds since 1970 as a date and a time.
fn instant(seconds: i64, nanos: u32) -> String {
    const DAY: i64 = 86_400;
    let of_day = u64::try_from(seconds.rem_euclid(DAY)).unwrap_or(0);
    let days = i32::try_from(seconds.div_euclid(DAY)).unwrap_or(i32::MAX);
    let nanos = of_day
        .saturating_mul(1_000_000_000)
        .saturating_add(nanos.into());
    format!("{} {}", format_date(days), time(nanos))
}

/// The offset of a zone, in seconds.
fn zone(offset: i32) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    let minutes = offset.unsigned_abs().div_euclid(60);
    let (hours, minutes) = (minutes.div_euclid(60), minutes.rem_euclid(60));
    if minutes == 0 {
        format!("{sign}{hours:02}")
    } else {
        format!("{sign}{hours:02}:{minutes:02}")
    }
}

/// What `spelt` says as `kind`.
pub(super) fn read(kind: Kind, spelt: &str) -> Option<Value> {
    match kind {
        Kind::One(Scalar::Json) => from_json(spelt),
        Kind::Many(Scalar::Json) => {
            let texts = literal::read(spelt, &list(Scalar::Text))?;
            let Value::List(texts) = texts else {
                return None;
            };
            let entries = texts.into_iter().map(|entry| {
                if let Value::Text(entry) = &entry {
                    from_json(entry)
                } else {
                    Some(entry)
                }
            });
            entries.collect::<Option<_>>().map(Value::List)
        }
        Kind::One(scalar) => stored(spelt, &scalar.declared()),
        Kind::Many(scalar) => stored(spelt, &list(scalar)),
    }
}

/// The type of the arrays of `entry`.
fn list(entry: Scalar) -> ValueType {
    ValueType::List {
        keyword: Keyword::new("LIST"),
        element_type: Box::new(entry.declared()),
        max_length: None,
    }
}

/// The value that `spelt` is of `declared`.
fn stored(spelt: &str, declared: &ValueType) -> Option<Value> {
    let said = literal::read(spelt, declared);
    let said = said.unwrap_or_else(|| Value::Text(spelt.to_owned()));
    store(said, declared).ok()
}
