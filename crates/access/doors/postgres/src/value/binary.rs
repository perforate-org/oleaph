//! Values in binary, each type as its `send` and `recv` of `PostgreSQL` have
//! it. All integers are big-endian.

use leaph_gql::value::uuid::Uuid;
use oleaph_gql::{Value, store};

use super::{from_json, numeric, to_json};
use crate::kind::{Kind, Scalar, declared};

/// The days from 1970 to 2000, where `PostgreSQL` counts from.
const EPOCH: i32 = 10_957;

/// The same in microseconds.
const EPOCH_MICROS: i64 = 10_957 * DAY_MICROS;

/// The version of how a `jsonb` lies, a byte before its text.
const JSONB: u8 = 1;

const DAY_MICROS: i64 = 86_400 * SECOND_MICROS;
const SECOND_MICROS: i64 = 1_000_000;

/// Appends `value` as `kind` has it; `None` when it is of another type.
pub(super) fn write(kind: Kind, value: &Value, out: &mut Vec<u8>) -> Option<()> {
    match (kind, value) {
        (Kind::One(Scalar::Int2Vector), Value::List(entries)) => {
            list(Scalar::Int2, 0, entries, out)
        }
        (Kind::One(Scalar::ObjectVector), Value::List(entries)) => {
            list(Scalar::Object, 0, entries, out)
        }
        (Kind::One(scalar), value) => one(scalar, value, out),
        (Kind::Many(scalar), Value::List(entries)) => list(scalar, 1, entries, out),
        (Kind::Many(_), _) => None,
    }
}

/// Appends an array of `entries`, each a `scalar`, whose places are counted
/// from `first`.
fn list(scalar: Scalar, first: i32, entries: &[Value], out: &mut Vec<u8>) -> Option<()> {
    let has_null = entries.contains(&Value::Null);
    let count = i32::try_from(entries.len()).ok()?;
    // Of one dimension, but of none when it is empty.
    out.extend_from_slice(&i32::from(count > 0).to_be_bytes());
    out.extend_from_slice(&i32::from(has_null).to_be_bytes());
    out.extend_from_slice(&Kind::One(scalar).oid().to_be_bytes());
    if count == 0 {
        return Some(());
    }
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(&first.to_be_bytes());
    for entry in entries {
        if *entry == Value::Null {
            out.extend_from_slice(&(-1_i32).to_be_bytes());
            continue;
        }
        let mut written = Vec::new();
        one(scalar, entry, &mut written)?;
        out.extend_from_slice(&i32::try_from(written.len()).ok()?.to_be_bytes());
        out.append(&mut written);
    }
    Some(())
}

fn one(scalar: Scalar, value: &Value, out: &mut Vec<u8>) -> Option<()> {
    if matches!(scalar, Scalar::Json | Scalar::Jsonb) {
        if scalar == Scalar::Jsonb {
            out.push(JSONB);
        }
        out.extend_from_slice(to_json(value).as_bytes());
        return Some(());
    }
    let mut put = |bytes: &[u8]| out.extend_from_slice(bytes);
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a value is one of its type, or of none that this writes"
    )]
    match store(value.clone(), &declared(scalar)).ok()? {
        Value::Bool(is) => put(&[u8::from(is)]),
        Value::Bytes(bytes) => put(&bytes),
        Value::Int16(number) => put(&number.to_be_bytes()),
        Value::Int32(number) => put(&number.to_be_bytes()),
        Value::Int64(number) => put(&number.to_be_bytes()),
        Value::Uint32(number) => put(&number.to_be_bytes()),
        Value::Float32(number) => put(&number.to_be_bytes()),
        Value::Float64(number) => put(&number.to_be_bytes()),
        Value::Decimal(number) => numeric::write(&number.to_string(), out)?,
        Value::Uuid(uuid) => put(&uuid.into_bytes()),
        Value::Text(text) => put(text.as_bytes()),
        Value::Date(days) => put(&days.checked_sub(EPOCH)?.to_be_bytes()),
        Value::LocalTime(nanos) => put(&micros(nanos)?.to_be_bytes()),
        Value::ZonedTime(nanos, offset) => {
            put(&micros(nanos)?.to_be_bytes());
            put(&offset.checked_neg()?.to_be_bytes());
        }
        Value::LocalDateTime(seconds, nanos) | Value::DateTime(seconds, nanos) => {
            let micros = seconds.checked_mul(SECOND_MICROS)?;
            let micros = micros.checked_add(i64::from(nanos.div_euclid(1000)))?;
            put(&micros.checked_sub(EPOCH_MICROS)?.to_be_bytes());
        }
        Value::Duration(months, nanos) => {
            let micros = nanos.checked_div(1000)?;
            let days = i32::try_from(micros.checked_div(DAY_MICROS)?).ok()?;
            put(&micros.checked_rem(DAY_MICROS)?.to_be_bytes());
            put(&days.to_be_bytes());
            put(&months.to_be_bytes());
        }
        _ => return None,
    }
    Some(())
}

/// What `bytes` are as `kind`.
pub(super) fn read(kind: Kind, bytes: &[u8]) -> Option<Value> {
    match kind {
        Kind::One(scalar) => value(scalar, bytes),
        Kind::Many(_) => array(bytes),
    }
}

/// The array that `bytes` are, which say what its entries are.
fn array(bytes: &[u8]) -> Option<Value> {
    let (dimensions, rest) = long(bytes)?;
    // Whether there is a NULL among them is seen below.
    let (_flags, rest) = long(rest)?;
    let (oid, rest) = long(rest)?;
    let Kind::One(scalar) = Kind::of_oid(u32::from_be_bytes(oid.to_be_bytes()))? else {
        return None;
    };
    if dimensions == 0 {
        return rest.is_empty().then(|| Value::List(Vec::new()));
    }
    let (count, rest) = long(rest)?;
    let (_first, mut rest) = long(rest)?;
    let mut entries = Vec::new();
    for _ in 0..count {
        let (length, after) = long(rest)?;
        if length == -1 {
            entries.push(Value::Null);
            rest = after;
            continue;
        }
        let length = usize::try_from(length).ok()?;
        let entry;
        (entry, rest) = after.split_at_checked(length)?;
        entries.push(value(scalar, entry)?);
    }
    (dimensions == 1 && rest.is_empty()).then_some(Value::List(entries))
}

fn value(scalar: Scalar, bytes: &[u8]) -> Option<Value> {
    let text = || str::from_utf8(bytes).ok().map(str::to_owned);
    Some(match scalar {
        Scalar::Bool => match bytes {
            [is] => Value::Bool(*is != 0),
            _ => return None,
        },
        Scalar::Bytes => Value::Bytes(bytes.to_vec()),
        Scalar::Int2 => Value::Int16(i16::from_be_bytes(bytes.try_into().ok()?)),
        Scalar::Int4 => Value::Int32(i32::from_be_bytes(bytes.try_into().ok()?)),
        Scalar::Int8 => Value::Int64(i64::from_be_bytes(bytes.try_into().ok()?)),
        Scalar::Float4 => Value::Float32(f32::from_be_bytes(bytes.try_into().ok()?)),
        Scalar::Float8 => Value::Float64(f64::from_be_bytes(bytes.try_into().ok()?)),
        Scalar::Numeric => store(Value::Text(numeric::read(bytes)?), &declared(scalar)).ok()?,
        Scalar::Object | Scalar::Class | Scalar::Function | Scalar::Namespace | Scalar::Type => {
            Value::Uint32(u32::from_be_bytes(bytes.try_into().ok()?))
        }
        Scalar::Text | Scalar::Varchar | Scalar::Char | Scalar::Letter | Scalar::Name => {
            Value::Text(text()?)
        }
        // They lie as arrays do.
        Scalar::Int2Vector | Scalar::ObjectVector => array(bytes)?,
        Scalar::Uuid => Value::Uuid(Uuid::from_bytes(bytes.try_into().ok()?)),
        Scalar::Json => from_json(&text()?)?,
        Scalar::Jsonb => match bytes.split_first()? {
            (&JSONB, spelt) => from_json(str::from_utf8(spelt).ok()?)?,
            _ => return None,
        },
        Scalar::Date => {
            let days = i32::from_be_bytes(bytes.try_into().ok()?);
            Value::Date(days.checked_add(EPOCH)?)
        }
        Scalar::Time => Value::LocalTime(nanos(bytes.try_into().ok()?)?),
        Scalar::TimeTz => {
            let (time, zone) = bytes.split_first_chunk()?;
            let offset = i32::from_be_bytes(zone.try_into().ok()?);
            Value::ZonedTime(nanos(*time)?, offset.checked_neg()?)
        }
        Scalar::Timestamp | Scalar::TimestampTz => {
            let micros = i64::from_be_bytes(bytes.try_into().ok()?);
            let micros = micros.checked_add(EPOCH_MICROS)?;
            let seconds = micros.div_euclid(SECOND_MICROS);
            let nanos = u32::try_from(micros.rem_euclid(SECOND_MICROS)).ok()?;
            let nanos = nanos.checked_mul(1000)?;
            if scalar == Scalar::Timestamp {
                Value::LocalDateTime(seconds, nanos)
            } else {
                Value::DateTime(seconds, nanos)
            }
        }
        Scalar::Interval => {
            let (micros, rest) = bytes.split_first_chunk()?;
            let (days, months) = long(rest)?;
            let months = i32::from_be_bytes(months.try_into().ok()?);
            let days = i64::from(days).checked_mul(DAY_MICROS)?;
            let micros = i64::from_be_bytes(*micros).checked_add(days)?;
            Value::Duration(months, micros.checked_mul(1000)?)
        }
    })
}

/// The integer at the start of `bytes`, and what follows it.
fn long(bytes: &[u8]) -> Option<(i32, &[u8])> {
    let (number, rest) = bytes.split_first_chunk()?;
    Some((i32::from_be_bytes(*number), rest))
}

/// `nanos` of a day in microseconds.
fn micros(nanos: u64) -> Option<i64> {
    i64::try_from(nanos.div_euclid(1000)).ok()
}

/// The nanoseconds of a day that microseconds in `bytes` are.
fn nanos(bytes: [u8; 8]) -> Option<u64> {
    let micros = i64::from_be_bytes(bytes);
    let is_of_a_day = (0..DAY_MICROS).contains(&micros);
    let micros = u64::try_from(micros).ok().filter(|_| is_of_a_day)?;
    micros.checked_mul(1000)
}
