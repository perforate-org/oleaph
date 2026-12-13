//! Values crossing between a script and Redis, as Redis converts them.
//!
//! A reply becomes: an integer a Lua integer, a bulk string a Lua string,
//! nil `false`, an array a sequence (a map one of its keys and values in
//! turn), a status `{ok = ...}` and an error `{err = ...}`. A Lua value
//! becomes: a number an integer (its fraction dropped), a string a bulk
//! string, `false` and `nil` nil, `true` the integer 1, a table with `err`
//! an error, one with `ok` a status, and any other table an array of its
//! values from 1 to the first nil.

use mlua::{Lua, Table, Value};
use oleaph_resp::{Refusal, Reply};

/// How deep a script's reply nests at most.
const DEEPEST: usize = 64;

/// `reply` as a Lua value.
pub(crate) fn to_lua(lua: &Lua, reply: Reply) -> mlua::Result<Value> {
    Ok(match reply {
        Reply::Status(status) => Value::Table(field(lua, "ok", status.as_bytes())?),
        Reply::Refused(refusal) => Value::Table(field(lua, "err", refusal.to_string().as_bytes())?),
        Reply::Integer(number) => Value::Integer(number),
        Reply::Bulk(bytes) => Value::String(lua.create_string(bytes)?),
        Reply::Array(replies) | Reply::Push(replies) | Reply::Several(replies) => {
            sequence(lua, replies)?
        }
        Reply::Map(pairs) => sequence(
            lua,
            pairs.into_iter().flat_map(<[Reply; 2]>::from).collect(),
        )?,
        Reply::Nil | Reply::NilArray | _ => Value::Boolean(false),
    })
}

fn sequence(lua: &Lua, replies: Vec<Reply>) -> mlua::Result<Value> {
    let table = lua.create_table_with_capacity(replies.len(), 0)?;
    for reply in replies {
        table.raw_push(to_lua(lua, reply)?)?;
    }
    Ok(Value::Table(table))
}

fn field(lua: &Lua, name: &str, text: &[u8]) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set(name, lua.create_string(text)?)?;
    Ok(table)
}

/// What a script that returned `value` replies.
pub(crate) fn from_lua(value: &Value) -> Reply {
    reply_of(value, DEEPEST)
}

fn reply_of(value: &Value, depth: usize) -> Reply {
    match value {
        Value::Boolean(true) => Reply::Integer(1),
        Value::Integer(number) => Reply::Integer(*number),
        Value::Number(number) => Reply::Integer(truncated(*number)),
        Value::String(text) => Reply::Bulk(text.as_bytes().to_vec()),
        Value::Table(table) => table_reply(table, depth),
        Value::Nil
        | Value::Boolean(false)
        | Value::LightUserData(_)
        | Value::Function(_)
        | Value::Thread(_)
        | Value::UserData(_)
        | Value::Error(_)
        | Value::Other(..) => Reply::Nil,
    }
}

fn table_reply(table: &Table, depth: usize) -> Reply {
    if let Ok(Value::String(message)) = table.raw_get::<Value>("err") {
        return Reply::Refused(Refusal::Scripted(message.to_string_lossy()));
    }
    if let Ok(Value::String(status)) = table.raw_get::<Value>("ok") {
        return Reply::Status(status.to_string_lossy().into());
    }
    let Some(deeper) = depth.checked_sub(1) else {
        return Reply::Refused(Refusal::Scripted("ERR reached lua stack limit".to_owned()));
    };
    let mut replies = Vec::new();
    for index in 1_i64.. {
        match table.raw_get::<Value>(index) {
            Ok(Value::Nil) | Err(_) => break,
            Ok(value) => replies.push(reply_of(&value, deeper)),
        }
    }
    Reply::Array(replies)
}

/// `number` without its fraction, as Redis takes a Lua number.
fn truncated(number: f64) -> i64 {
    if number.is_nan() {
        return 0;
    }
    // A cast saturates at the ends of i64.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::as_conversions,
        reason = "Redis drops the fraction, and no conversion but a cast does"
    )]
    let whole = number.trunc() as i64;
    whole
}

/// `number` as an argument of a command, as Redis writes it: an
/// integer when it is one within 2^62, and otherwise as `fpconv_dtoa`
/// does, its shortest digits, plain unless the point falls far from
/// them, and then `d.ddde+x`.
pub(crate) fn number_text(number: f64) -> String {
    if let Some(whole) = whole(number) {
        return whole.to_string();
    }
    let sign = if number.is_sign_negative() { "-" } else { "" };
    if number.is_nan() {
        return format!("{sign}nan");
    }
    if number.is_infinite() {
        return format!("{sign}inf");
    }
    let scientific = format!("{:e}", number.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent: i32 = exponent.parse().unwrap_or(0);
    format!("{sign}{}", placed(&digits, exponent))
}

/// `number` as an integer, when it is one within 2^62 (`double2ll`).
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "within 2^62 an integral double converts exactly, and no conversion but a cast does"
)]
fn whole(number: f64) -> Option<i64> {
    // 2^62.
    const BOUND: f64 = f64::from_bits(0x43D0_0000_0000_0000);
    (number.fract() == 0.0 && number.abs() <= BOUND).then_some(number as i64)
}

/// `number` as a float, if one holds it exactly.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "a float holds the double exactly or it is refused, and no conversion but a cast tries"
)]
pub(crate) fn narrow(number: f64) -> Option<f32> {
    let narrow = number as f32;
    (f64::from(narrow).to_bits() == number.to_bits()).then_some(narrow)
}

/// `number` as the nearest double, as Lua 5.1 holds it.
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "Lua 5.1 holds every number as a double, and no conversion but a cast rounds to one"
)]
pub(crate) const fn wide(number: u64) -> f64 {
    number as f64
}

/// `number`, which Lua 5.1 held as a double, as an argument of a
/// command: as [`number_text`] writes the double.
pub(crate) fn integer_text(number: i64) -> String {
    number_text(double(number))
}

/// `number`, which Lua 5.1 held as a double, as that double.
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "Lua 5.1 holds every number as a double, so the integer came from one exactly"
)]
pub(crate) const fn double(number: i64) -> f64 {
    number as f64
}

/// `digits`, the first of them at ten to the `exponent`, as
/// `fpconv_dtoa` places its point.
fn placed(digits: &str, exponent: i32) -> String {
    let count = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    // Ten to the power of the last digit.
    let last = exponent.saturating_sub(count.saturating_sub(1));
    let far = exponent.saturating_abs();
    if last >= 0 {
        if far < count.saturating_add(7) {
            let zeros = usize::try_from(last).unwrap_or(0);
            return format!("{digits}{}", "0".repeat(zeros));
        }
    } else if last > -7 || far < 4 {
        let whole = count.saturating_add(last);
        return usize::try_from(whole)
            .ok()
            .filter(|&whole| whole > 0)
            .map_or_else(
                || {
                    let zeros = usize::try_from(whole.saturating_neg()).unwrap_or(0);
                    format!("0.{}{digits}", "0".repeat(zeros))
                },
                |whole| {
                    let (whole, fraction) = digits.split_at_checked(whole).unwrap_or((digits, ""));
                    format!("{whole}.{fraction}")
                },
            );
    }
    let (first, rest) = digits.split_at_checked(1).unwrap_or((digits, ""));
    let point = if rest.is_empty() { "" } else { "." };
    let sign = if exponent.is_negative() { '-' } else { '+' };
    format!("{first}{point}{rest}e{sign}{far}")
}
