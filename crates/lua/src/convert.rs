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
            pairs
                .into_iter()
                .flat_map(<[Reply; 2]>::from)
                .collect(),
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

/// `number` as an argument of a command: an integer without its point
/// when it is one, as Redis writes it with `%.17g`.
pub(crate) fn number_text(number: f64) -> String {
    if number.fract() == 0.0 && number.abs() < 1e17 {
        format!("{number:.0}")
    } else {
        format!("{number}")
    }
}
