//! Values as the texts that `PostgreSQL` writes for them.

use std::fmt::Write as _;
use std::iter::Peekable;
use std::str::Chars;

use leaph_gql::ast::ValueType;
use leaph_gql::value::temporal::{format_date, format_time};
use leaph_sql::interval;
use oleaph_gql::{Value, store};

use super::{Kind, Scalar, from_json, to_json};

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
        (Kind::One(Scalar::Json), value) => to_json(value),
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
        if number > 0.0 {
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
        Kind::One(scalar) => one(scalar, spelt),
        Kind::Many(scalar) => {
            let entries = entries(spelt.trim())?
                .into_iter()
                .map(|entry| entry.map_or(Some(Value::Null), |entry| one(scalar, &entry)));
            entries.collect::<Option<_>>().map(Value::List)
        }
    }
}

fn one(scalar: Scalar, spelt: &str) -> Option<Value> {
    match scalar {
        Scalar::Bytes => bytes(spelt),
        Scalar::Json => from_json(spelt),
        Scalar::Interval => {
            let words =
                || interval::read(spelt).map(|(months, nanos)| Value::Duration(months, nanos));
            stored(spelt.to_owned(), &ValueType::Duration).or_else(words)
        }
        Scalar::TimestampTz | Scalar::TimeTz => stored(minutes(spelt), &scalar.declared()),
        // Clients write an instant with its zone for any of these.
        Scalar::Date => {
            let (date, _) = halves(spelt);
            let date = if date.is_empty() { spelt } else { date };
            stored(date.trim().to_owned(), &scalar.declared())
        }
        Scalar::Time => stored(bare(halves(spelt).1).to_owned(), &scalar.declared()),
        Scalar::Timestamp => {
            let (date, time) = halves(spelt);
            let spelt = if date.is_empty() {
                spelt.to_owned()
            } else {
                format!("{date} {}", bare(time))
            };
            stored(spelt, &scalar.declared())
        }
        Scalar::Bool
        | Scalar::Int2
        | Scalar::Int4
        | Scalar::Int8
        | Scalar::Float4
        | Scalar::Float8
        | Scalar::Numeric
        | Scalar::Text
        | Scalar::Varchar
        | Scalar::Uuid => stored(spelt.to_owned(), &scalar.declared()),
    }
}

/// The date and the time in `spelt`, which may be of the time alone.
fn halves(spelt: &str) -> (&str, &str) {
    let spelt = spelt.trim();
    spelt.split_once(['T', ' ']).unwrap_or(("", spelt))
}

/// `time` without its zone.
fn bare(time: &str) -> &str {
    let zone = time.find(['Z', 'z', '+', '-']);
    zone.and_then(|end| time.get(..end)).unwrap_or(time)
}

/// The value that `spelt` is of `declared`.
fn stored(spelt: String, declared: &ValueType) -> Option<Value> {
    store(Value::Text(spelt), declared).ok()
}

/// `spelt`, whose zone may say hours alone, with the minutes of it.
fn minutes(spelt: &str) -> String {
    let spelt = spelt.trim();
    let zone = spelt.rfind(['+', '-']).filter(|at| *at > 0);
    let zone = zone.and_then(|at| spelt.split_at_checked(at));
    match zone {
        Some((time, zone)) if time.contains(':') && zone.len() == 3 => format!("{spelt}:00"),
        Some((time, zone)) if time.contains(':') && zone.len() == 5 => {
            let (hours, minutes) = zone.split_at_checked(3).unwrap_or((zone, ""));
            format!("{time}{hours}:{minutes}")
        }
        _ => spelt.to_owned(),
    }
}

/// Bytes as `\x` and their hexadecimal digits, or as letters in which `\`
/// begins three octal digits or is written twice.
fn bytes(spelt: &str) -> Option<Value> {
    let Some(digits) = spelt.strip_prefix("\\x") else {
        return escaped(spelt.as_bytes()).map(Value::Bytes);
    };
    let (pairs, rest) = digits.as_bytes().as_chunks::<2>();
    let byte = |pair: &[u8; 2]| u8::from_str_radix(str::from_utf8(pair).ok()?, 16).ok();
    let bytes = pairs.iter().map(byte).collect::<Option<_>>()?;
    rest.is_empty().then_some(Value::Bytes(bytes))
}

fn escaped(mut spelt: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        let (byte, length) = match spelt {
            [] => return Some(bytes),
            [b'\\', b'\\', ..] => (b'\\', 2),
            [b'\\', digits @ ..] => {
                let octal = str::from_utf8(digits.get(..3)?).ok()?;
                (u8::from_str_radix(octal, 8).ok()?, 4)
            }
            [byte, ..] => (*byte, 1),
        };
        bytes.push(byte);
        spelt = spelt.get(length..)?;
    }
}

/// The letters of an array that are not read yet.
type Letters<'a> = Peekable<Chars<'a>>;

/// The entries of the array `{a,"b",NULL}`, `None` for NULL.
fn entries(spelt: &str) -> Option<Vec<Option<String>>> {
    let within = spelt.strip_prefix('{')?.strip_suffix('}')?;
    let mut entries = Vec::new();
    if within.trim().is_empty() {
        return Some(entries);
    }
    let mut letters = within.chars().peekable();
    loop {
        skip(&mut letters);
        entries.push(if letters.next_if_eq(&'"').is_some() {
            Some(within_quotes(&mut letters)?)
        } else {
            let entry = unquoted(&mut letters)?;
            (!entry.eq_ignore_ascii_case("null")).then_some(entry)
        });
        skip(&mut letters);
        match letters.next() {
            Some(',') => {}
            Some(_) => return None,
            None => return Some(entries),
        }
    }
}

fn skip(letters: &mut Letters<'_>) {
    while letters.next_if(|letter| letter.is_whitespace()).is_some() {}
}

/// The entry up to the quote that ends it.
fn within_quotes(letters: &mut Letters<'_>) -> Option<String> {
    let mut entry = String::new();
    loop {
        match letters.next()? {
            '"' => return Some(entry),
            '\\' => entry.push(letters.next()?),
            letter => entry.push(letter),
        }
    }
}

/// The entry up to a comma. There are no arrays in it.
fn unquoted(letters: &mut Letters<'_>) -> Option<String> {
    let mut entry = String::new();
    while let Some(letter) = letters.next_if(|letter| *letter != ',') {
        entry.push(letter);
    }
    let entry = entry.trim();
    let is_plain = !entry.is_empty() && !entry.contains(['{', '}', '"']);
    is_plain.then(|| entry.to_owned())
}
