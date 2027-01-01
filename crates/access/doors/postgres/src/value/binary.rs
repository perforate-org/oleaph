//! Values in binary, each type as its `send` and `recv` of `PostgreSQL` have
//! it. All integers are big-endian.

use std::net::IpAddr;

use leaph_gql::value::network::Network;
use leaph_gql::value::search::{TsQuery, TsVector};
use leaph_gql::value::uuid::Uuid;
use leaph_gql::value::vector::Vector;
use oleaph_gql::{Value, store};

use super::array::{self, Array};
use super::{from_json, numeric, to_json};
use crate::kind::{Extent, Kind, Scalar, declared};

/// What a vector has after the count of its numbers.
const UNUSED: [u8; 2] = [0; 2];

/// The days from 1970 to 2000, where `PostgreSQL` counts from.
const EPOCH: i32 = 10_957;

/// The same in microseconds.
const EPOCH_MICROS: i64 = 10_957 * DAY_MICROS;

/// The version of how a `jsonb` lies, a byte before its text.
const JSONB: u8 = 1;

/// What an address of IPv4 begins with, and one of IPv6.
const FAMILIES: [u8; 2] = [2, 3];

const DAY_MICROS: i64 = 86_400 * SECOND_MICROS;
const SECOND_MICROS: i64 = 1_000_000;

/// Appends `value` as `kind` has it; `None` when it is of another type.
pub(super) fn write(kind: Kind, value: &Value, out: &mut Vec<u8>) -> Option<()> {
    match (kind, value) {
        (Kind::One(Scalar::Int2Vector), Value::List(entries)) => {
            list(Kind::One(Scalar::Int2), 0, &Array::of(entries).ok()?, out)
        }
        (Kind::One(Scalar::ObjectVector), Value::List(entries)) => {
            list(Kind::One(Scalar::Object), 0, &Array::of(entries).ok()?, out)
        }
        (Kind::One(scalar), value) => one(scalar, value, out),
        (Kind::Label(_), value) => one(Scalar::Text, value, out),
        (Kind::Many(scalar), Value::List(entries)) => {
            list(Kind::One(scalar), 1, &Array::of(entries).ok()?, out)
        }
        (Kind::Labels(of), Value::List(entries)) => {
            list(Kind::Label(of), 1, &Array::of(entries).ok()?, out)
        }
        (Kind::Many(_) | Kind::Labels(_), _) => None,
    }
}

/// Appends `array`, whose entries are each of `kind` and whose places are
/// counted from `first`.
fn list(kind: Kind, first: i32, array: &Array<'_>, out: &mut Vec<u8>) -> Option<()> {
    let has_null = array.entries().contains(&&Value::Null);
    let dimensions = i32::try_from(array.lengths().len()).ok()?;
    out.extend_from_slice(&dimensions.to_be_bytes());
    out.extend_from_slice(&i32::from(has_null).to_be_bytes());
    out.extend_from_slice(&kind.oid().to_be_bytes());
    for length in array.lengths() {
        out.extend_from_slice(&i32::try_from(*length).ok()?.to_be_bytes());
        out.extend_from_slice(&first.to_be_bytes());
    }
    for entry in array.entries() {
        if **entry == Value::Null {
            out.extend_from_slice(&(-1_i32).to_be_bytes());
            continue;
        }
        let mut written = Vec::new();
        one(kind.plain().0, entry, &mut written)?;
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
        Value::TsVector(vector) => put(&vector.sent()),
        Value::TsQuery(query) => put(&query.sent()),
        Value::Vector(vector) => {
            put(&u16::try_from(vector.dimensions()).ok()?.to_be_bytes());
            put(&UNUSED);
            for number in vector.numbers() {
                put(&number.to_be_bytes());
            }
        }
        Value::Inet(address) => put(&addressed(address, 0)),
        Value::Cidr(network) => put(&addressed(network, 1)),
        Value::Text(text) => put(text.as_bytes()),
        Value::Date(days) => put(&days.checked_sub(EPOCH)?.to_be_bytes()),
        Value::LocalTime(nanos) => put(&micros(nanos)?.to_be_bytes()),
        Value::ZonedTime(nanos, offset) => {
            put(&micros(nanos)?.to_be_bytes());
            put(&offset.checked_neg()?.to_be_bytes());
        }
        Value::LocalDateTime(seconds, nanos)
        | Value::DateTime(seconds, nanos)
        | Value::ZonedDateTime(seconds, nanos, _) => {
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
    match kind.plain() {
        (scalar, Extent::One) => value(scalar, bytes),
        (_, Extent::Many) => listed(bytes),
    }
}

/// The array that `bytes` are, which say what its entries are.
fn listed(bytes: &[u8]) -> Option<Value> {
    let (dimensions, rest) = long(bytes)?;
    // Whether there is a NULL among them is seen below.
    let (_flags, rest) = long(rest)?;
    let (oid, mut rest) = long(rest)?;
    let of = Kind::of_oid(u32::from_be_bytes(oid.to_be_bytes()))?;
    let (scalar, Extent::One) = of.plain() else {
        return None;
    };
    if dimensions == 0 {
        return rest.is_empty().then(|| Value::List(Vec::new()));
    }
    let mut lengths = Vec::new();
    for _ in 0..dimensions {
        let (length, after) = long(rest)?;
        lengths.push(usize::try_from(length).ok()?);
        let _first;
        (_first, rest) = long(after)?;
    }
    let mut entries = Vec::new();
    while !rest.is_empty() {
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
    let count = lengths
        .iter()
        .try_fold(1, |count: usize, length| count.checked_mul(*length));
    if count != Some(entries.len()) {
        return None;
    }
    array::within(&lengths, entries)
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
        Scalar::Int2Vector | Scalar::ObjectVector => listed(bytes)?,
        Scalar::Uuid => Value::Uuid(Uuid::from_bytes(bytes.try_into().ok()?)),
        Scalar::Inet => Value::Inet(address(bytes)?),
        Scalar::Cidr => {
            let network = address(bytes)?;
            (network.network() == network).then_some(Value::Cidr(network))?
        }
        Scalar::TsVector => Value::TsVector(TsVector::received(bytes)?),
        Scalar::TsQuery => Value::TsQuery(TsQuery::received(bytes)?),
        Scalar::Vector => Value::Vector(vector(bytes)?),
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
                Value::ZonedDateTime(seconds, nanos, 0)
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

/// `address`, and whether it `is_block`, as a client reads it: `family u8 | bits
/// u8 | is block u8 | length u8 | address`.
fn addressed(address: Network, is_block: u8) -> Vec<u8> {
    let [four, six] = FAMILIES;
    let head = |family, length| [family, address.bits(), is_block, length];
    match address.address() {
        IpAddr::V4(of) => [&head(four, 4)[..], &of.octets()].concat(),
        IpAddr::V6(of) => [&head(six, 16)[..], &of.octets()].concat(),
    }
}

/// The address that `bytes` are, as [`addressed`] has it. Whether a client says
/// that it is a network is not looked at, as `PostgreSQL` does not.
fn address(bytes: &[u8]) -> Option<Network> {
    let [four, six] = FAMILIES;
    let ([family, bits, _, length], address) = bytes.split_first_chunk()?;
    let address = match (*family, *length) {
        (family, 4) if family == four => IpAddr::from(<[u8; 4]>::try_from(address).ok()?),
        (family, 16) if family == six => IpAddr::from(<[u8; 16]>::try_from(address).ok()?),
        _ => return None,
    };
    Network::new(address, *bits)
}

/// The vector that `bytes` are, as `pgvector` has it: `count u16 | 0 u16 | f32*`.
fn vector(bytes: &[u8]) -> Option<Vector> {
    let (count, rest) = bytes.split_first_chunk()?;
    let (unused, rest) = rest.split_first_chunk()?;
    let (numbers, cut) = rest.as_chunks();
    let is_whole = numbers.len() == usize::from(u16::from_be_bytes(*count));
    let is_it = is_whole && cut.is_empty() && *unused == UNUSED;
    let numbers = numbers.iter().copied().map(f32::from_be_bytes);
    is_it.then(|| Vector::new(numbers).ok()).flatten()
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
