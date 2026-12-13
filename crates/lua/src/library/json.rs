//! `cjson`: values to JSON and back, as Redis's lua-cjson writes and
//! reads them with its defaults.

use std::cell::RefCell;
use std::fmt;

use mlua::{Lua, LuaString, Table, Value};
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};

/// How deep tables may nest: lua-cjson allows a thousand, but each
/// level is a frame on a stack shared with the rest of the replica, so
/// as deep as `serde_json` reads.
const DEEPEST: usize = 128;

/// The library.
pub(super) fn library(lua: &Lua) -> mlua::Result<Table> {
    let library = lua.create_table()?;
    library.raw_set(
        "encode",
        super::function(lua, |state, value: Value| {
            let mut out = Vec::new();
            encode(&value, 0, &mut out)?;
            state.create_string(out)
        })?,
    )?;
    library.raw_set(
        "decode",
        super::function(lua, |state, text: LuaString| {
            decode(state, &text.as_bytes())
        })?,
    )?;
    library.raw_set("null", Value::NULL)?;
    Ok(library)
}

/// An error raised as lua-cjson words it.
fn refused(what: &str) -> mlua::Error {
    mlua::Error::RuntimeError(format!("Cannot serialise {what}"))
}

/// Appends `value`, nested `depth` tables deep, as JSON.
fn encode(value: &Value, depth: usize, out: &mut Vec<u8>) -> mlua::Result<()> {
    match value {
        // The only light user data a script reaches is `cjson.null`.
        Value::Nil | Value::LightUserData(_) => out.extend_from_slice(b"null"),
        Value::Boolean(true) => out.extend_from_slice(b"true"),
        Value::Boolean(false) => out.extend_from_slice(b"false"),
        Value::Integer(number) => number_into(crate::convert::double(*number), out)?,
        Value::Number(number) => number_into(*number, out)?,
        Value::String(text) => string_into(&text.as_bytes(), out),
        Value::Table(table) => {
            let depth = depth.saturating_add(1);
            if depth > DEEPEST {
                return Err(refused(&format!("table: excessive nesting ({depth})")));
            }
            match length(table)? {
                Some(length) => array_into(table, length, depth, out)?,
                None => object_into(table, depth, out)?,
            }
        }
        other @ (Value::Function(_)
        | Value::Thread(_)
        | Value::UserData(_)
        | Value::Error(_)
        | Value::Other(..)) => {
            return Err(refused(&format!(
                "{}: type not supported",
                other.type_name()
            )));
        }
    }
    Ok(())
}

/// The length of `table` as an array, if it is one: keys 1 to the
/// largest, not too sparse. An empty table is an object.
fn length(table: &Table) -> mlua::Result<Option<usize>> {
    let mut largest = 0_usize;
    let mut items = 0_usize;
    for pair in table.clone().pairs::<Value, Value>() {
        let (key, _value) = pair?;
        let Some(index) = index(&key) else {
            return Ok(None);
        };
        largest = largest.max(index);
        items = items.saturating_add(1);
    }
    if largest > items.saturating_mul(2) && largest > 10 {
        return Err(refused("table: excessively sparse array"));
    }
    Ok((largest > 0).then_some(largest))
}

/// `key` as an index from one, if it is a whole number that is one: one
/// Lua holds as a double is not, as mlua gives every whole one in range
/// as an integer.
fn index(key: &Value) -> Option<usize> {
    match key {
        Value::Integer(number) => usize::try_from(*number).ok().filter(|&index| index >= 1),
        Value::Nil
        | Value::Boolean(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Table(_)
        | Value::LightUserData(_)
        | Value::Function(_)
        | Value::Thread(_)
        | Value::UserData(_)
        | Value::Error(_)
        | Value::Other(..) => None,
    }
}

/// Appends `table`'s first `length` values as a JSON array.
fn array_into(table: &Table, length: usize, depth: usize, out: &mut Vec<u8>) -> mlua::Result<()> {
    out.push(b'[');
    for index in 1..=length {
        if index > 1 {
            out.push(b',');
        }
        encode(&table.raw_get::<Value>(index)?, depth, out)?;
    }
    out.push(b']');
    Ok(())
}

/// Appends `table` as a JSON object, its keys in the order Lua walks
/// them.
fn object_into(table: &Table, depth: usize, out: &mut Vec<u8>) -> mlua::Result<()> {
    out.push(b'{');
    for (at, pair) in table.clone().pairs::<Value, Value>().enumerate() {
        let (key, value) = pair?;
        if at > 0 {
            out.push(b',');
        }
        match key {
            Value::String(text) => string_into(&text.as_bytes(), out),
            Value::Integer(number) => {
                out.push(b'"');
                number_into(crate::convert::double(number), out)?;
                out.push(b'"');
            }
            Value::Number(number) => {
                out.push(b'"');
                number_into(number, out)?;
                out.push(b'"');
            }
            Value::Nil
            | Value::Boolean(_)
            | Value::Table(_)
            | Value::LightUserData(_)
            | Value::Function(_)
            | Value::Thread(_)
            | Value::UserData(_)
            | Value::Error(_)
            | Value::Other(..) => return Err(refused("table key must be a number or string")),
        }
        out.push(b':');
        encode(&value, depth, out)?;
    }
    out.push(b'}');
    Ok(())
}

/// Appends `number` as `%.14g` writes it, refusing what JSON cannot
/// hold.
fn number_into(number: f64, out: &mut Vec<u8>) -> mlua::Result<()> {
    if !number.is_finite() {
        return Err(refused("number: must not be NaN or Inf"));
    }
    out.extend_from_slice(general(number).as_bytes());
    Ok(())
}

/// `number` as C's `%.14g`: fourteen significant digits, trailing zeros
/// dropped, in exponent form when the exponent is below -4 or not below
/// fourteen.
fn general(number: f64) -> String {
    if number == 0.0 {
        return if number.is_sign_negative() { "-0" } else { "0" }.to_owned();
    }
    let scientific = format!("{number:.13e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if (-4..14).contains(&exponent) {
        let decimals = usize::try_from(13_i32.saturating_sub(exponent)).unwrap_or(0);
        trimmed(&format!("{number:.decimals$}")).to_owned()
    } else {
        let sign = if exponent.is_negative() { '-' } else { '+' };
        format!(
            "{}e{sign}{:02}",
            trimmed(mantissa),
            exponent.saturating_abs()
        )
    }
}

/// `text` without the zeros that end its fraction, nor a point left
/// alone.
fn trimmed(text: &str) -> &str {
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        text
    }
}

/// Appends `text` as a JSON string, escaped as lua-cjson escapes it:
/// `/` and DEL too.
fn string_into(text: &[u8], out: &mut Vec<u8>) {
    out.push(b'"');
    for &byte in text {
        match byte {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'/' => out.extend_from_slice(b"\\/"),
            b'\x08' => out.extend_from_slice(b"\\b"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\x0c' => out.extend_from_slice(b"\\f"),
            b'\r' => out.extend_from_slice(b"\\r"),
            0..=0x1f | 0x7f => out.extend_from_slice(format!("\\u{byte:04x}").as_bytes()),
            _ => out.push(byte),
        }
    }
    out.push(b'"');
}

/// `text` read as JSON into Lua values: objects and arrays as tables,
/// `null` as `cjson.null`.
fn decode(lua: &Lua, text: &[u8]) -> mlua::Result<Value> {
    let failed = RefCell::new(None);
    let mut reader = serde_json::Deserializer::from_slice(text);
    let read = Into {
        lua,
        failed: &failed,
    }
    .deserialize(&mut reader)
    .and_then(|value| reader.end().map(|()| value));
    if let Some(error) = failed.take() {
        return Err(error);
    }
    read.map_err(|error| {
        mlua::Error::RuntimeError(format!("Expected value but found invalid JSON: {error}"))
    })
}

/// Reads a JSON value into a Lua one, keeping the Lua error that ended
/// it, if one did.
#[derive(Clone, Copy)]
struct Into<'lua> {
    lua: &'lua Lua,
    failed: &'lua RefCell<Option<mlua::Error>>,
}

impl Into<'_> {
    /// `made`, or a serde error that stands for its Lua error, kept.
    fn kept<T, E: de::Error>(self, made: mlua::Result<T>) -> Result<T, E> {
        made.map_err(|error| {
            let message = error.to_string();
            let _first = self.failed.borrow_mut().get_or_insert(error);
            E::custom(message)
        })
    }
}

impl<'de> DeserializeSeed<'de> for Into<'_> {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Into<'_> {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Boolean(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Integer(v))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Value, E> {
        Ok(
            i64::try_from(v)
                .map_or_else(|_| Value::Number(crate::convert::wide(v)), Value::Integer),
        )
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
        Ok(Value::Number(v))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Value, E> {
        self.kept(self.lua.create_string(v).map(Value::String))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::NULL)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let table = self.kept(self.lua.create_table())?;
        let mut index = 0_usize;
        while let Some(value) = seq.next_element_seed(self)? {
            index = index.saturating_add(1);
            self.kept(table.raw_set(index, value))?;
        }
        Ok(Value::Table(table))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let table = self.kept(self.lua.create_table())?;
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value_seed(self)?;
            let key = self.kept(self.lua.create_string(&key))?;
            self.kept(table.raw_set(key, value))?;
        }
        Ok(Value::Table(table))
    }
}
