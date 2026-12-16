//! `cmsgpack`: values to `MessagePack` and back, as Redis's
//! lua-cmsgpack packs and unpacks them.

use mlua::{Lua, LuaString, MultiValue, Table, Value, Variadic};

/// How deep tables may nest; a table deeper packs as nil.
const DEEPEST: usize = 16;

/// The library.
pub(super) fn library(lua: &Lua) -> mlua::Result<Table> {
    let library = lua.create_table()?;
    library.raw_set(
        "pack",
        super::function(lua, |state, values: Variadic<Value>| {
            if values.is_empty() {
                return Err(mlua::Error::RuntimeError(
                    "bad argument #0 (MessagePack pack needs input.)".to_owned(),
                ));
            }
            let mut out = Vec::new();
            for value in values.iter() {
                pack(value, 0, &mut out)?;
            }
            state.create_string(out)
        })?,
    )?;
    library.raw_set(
        "unpack",
        super::function(lua, |state, text: LuaString| {
            unpack(state, &text.as_bytes(), Taking::All)
        })?,
    )?;
    library.raw_set(
        "unpack_one",
        super::function(lua, |state, (text, offset): (LuaString, Option<i64>)| {
            unpack(
                state,
                &text.as_bytes(),
                Taking::Some {
                    limit: 1,
                    offset: offset.unwrap_or(0),
                },
            )
        })?,
    )?;
    library.raw_set(
        "unpack_limit",
        super::function(
            lua,
            |state, (text, limit, offset): (LuaString, i64, Option<i64>)| {
                unpack(
                    state,
                    &text.as_bytes(),
                    Taking::Some {
                        limit,
                        offset: offset.unwrap_or(0),
                    },
                )
            },
        )?,
    )?;
    Ok(library)
}

/// Appends `value`, `depth` tables deep, packed.
fn pack(value: &Value, depth: usize, out: &mut Vec<u8>) -> mlua::Result<()> {
    match value {
        Value::Boolean(true) => out.push(0xc3),
        Value::Boolean(false) => out.push(0xc2),
        Value::Integer(number) => integer(*number, out),
        // mlua gives every whole number in range as an integer.
        Value::Number(number) => double(*number, out),
        Value::String(text) => bytes(&text.as_bytes(), out),
        Value::Table(table) if depth < DEEPEST => {
            let depth = depth.saturating_add(1);
            if let Some(length) = length(table)? {
                sized(out, length, (0x90, 15), [0xdc, 0xdd]);
                for index in 1..=length {
                    pack(&table.raw_get::<Value>(index)?, depth, out)?;
                }
            } else {
                // Counted first, then walked again: holding every pair
                // at once would hold a reference to each in Lua's stack.
                let count = table.clone().pairs::<Value, Value>().count();
                sized(out, count, (0x80, 15), [0xde, 0xdf]);
                for pair in table.clone().pairs::<Value, Value>() {
                    let (key, item) = pair?;
                    pack(&key, depth, out)?;
                    pack(&item, depth, out)?;
                }
            }
        }
        Value::Nil
        | Value::Table(_)
        | Value::LightUserData(_)
        | Value::Function(_)
        | Value::Thread(_)
        | Value::UserData(_)
        | Value::Error(_)
        | Value::Other(..) => out.push(0xc0),
    }
    Ok(())
}

/// The length of `table` as an array, if its keys are exactly 1 to it:
/// whole numbers, which mlua gives as integers.
fn length(table: &Table) -> mlua::Result<Option<usize>> {
    let mut largest = 0_usize;
    let mut count = 0_usize;
    for pair in table.clone().pairs::<Value, Value>() {
        let (key, _value) = pair?;
        let index = match key {
            Value::Integer(number) => usize::try_from(number).ok().filter(|&index| index >= 1),
            Value::Nil
            | Value::Number(_)
            | Value::Boolean(_)
            | Value::String(_)
            | Value::Table(_)
            | Value::LightUserData(_)
            | Value::Function(_)
            | Value::Thread(_)
            | Value::UserData(_)
            | Value::Error(_)
            | Value::Other(..) => None,
        };
        let Some(index) = index else {
            return Ok(None);
        };
        largest = largest.max(index);
        count = count.saturating_add(1);
    }
    Ok((largest == count).then_some(count))
}

/// Appends the head of a sequence of `length`: fixed under `fixed.1`
/// with `fixed.0`, else a 16- or 32-bit length after `wide`.
fn sized(out: &mut Vec<u8>, length: usize, fixed: (u8, usize), wide: [u8; 2]) {
    let [sixteen, thirty_two] = wide;
    if let Some(small) = u8::try_from(length).ok().filter(|_| length <= fixed.1) {
        out.push(fixed.0.saturating_add(small));
    } else if let Ok(length) = u16::try_from(length) {
        out.push(sixteen);
        out.extend_from_slice(&length.to_be_bytes());
    } else {
        out.push(thirty_two);
        out.extend_from_slice(&u32::try_from(length).unwrap_or(u32::MAX).to_be_bytes());
    }
}

/// Appends `text`: fixed under 32 bytes, else with an 8-, 16- or 32-bit
/// length.
fn bytes(text: &[u8], out: &mut Vec<u8>) {
    let length = text.len();
    if let Some(small) = u8::try_from(length).ok().filter(|&small| small < 32) {
        out.push(0xa0_u8.saturating_add(small));
    } else if let Ok(length) = u8::try_from(length) {
        out.extend_from_slice(&[0xd9, length]);
    } else if let Ok(length) = u16::try_from(length) {
        out.push(0xda);
        out.extend_from_slice(&length.to_be_bytes());
    } else {
        out.push(0xdb);
        out.extend_from_slice(&u32::try_from(length).unwrap_or(u32::MAX).to_be_bytes());
    }
    out.extend_from_slice(text);
}

/// Appends `number` in the fewest bytes.
fn integer(number: i64, out: &mut Vec<u8>) {
    if let Ok(small) = u8::try_from(number) {
        if small <= 0x7f {
            out.push(small);
        } else {
            out.extend_from_slice(&[0xcc, small]);
        }
    } else if let Ok(wide) = u16::try_from(number) {
        out.push(0xcd);
        out.extend_from_slice(&wide.to_be_bytes());
    } else if let Ok(wide) = u32::try_from(number) {
        out.push(0xce);
        out.extend_from_slice(&wide.to_be_bytes());
    } else if number.is_positive() {
        out.push(0xcf);
        out.extend_from_slice(&number.to_be_bytes());
    } else if let Ok(small) = i8::try_from(number) {
        if small < -32 {
            out.push(0xd0);
        }
        out.extend_from_slice(&small.to_be_bytes());
    } else if let Ok(wide) = i16::try_from(number) {
        out.push(0xd1);
        out.extend_from_slice(&wide.to_be_bytes());
    } else if let Ok(wide) = i32::try_from(number) {
        out.push(0xd2);
        out.extend_from_slice(&wide.to_be_bytes());
    } else {
        out.push(0xd3);
        out.extend_from_slice(&number.to_be_bytes());
    }
}

/// Appends `number` as a float when one holds it exactly, else as a
/// double.
fn double(number: f64, out: &mut Vec<u8>) {
    if let Some(narrow) = crate::convert::narrow(number) {
        out.push(0xca);
        out.extend_from_slice(&narrow.to_be_bytes());
    } else {
        out.push(0xcb);
        out.extend_from_slice(&number.to_be_bytes());
    }
}

/// How many values to unpack, from where.
#[derive(Clone, Copy)]
enum Taking {
    /// Every value, and only them.
    All,
    /// At most `limit` values from `offset`, after where the next
    /// starts, or -1 past the end.
    Some { limit: i64, offset: i64 },
}

/// The values packed in `text`, as `taking` says.
fn unpack(lua: &Lua, text: &[u8], taking: Taking) -> mlua::Result<MultiValue> {
    let (limit, offset) = match taking {
        Taking::All => (usize::MAX, 0),
        Taking::Some { limit, offset } => {
            let (Ok(limit), Ok(offset)) = (usize::try_from(limit), usize::try_from(offset)) else {
                return Err(mlua::Error::RuntimeError(format!(
                    "Invalid request to unpack with offset of {offset} and limit of {limit}."
                )));
            };
            if offset > text.len() {
                return Err(mlua::Error::RuntimeError(format!(
                    "Start offset {offset} greater than input length {}.",
                    text.len()
                )));
            }
            (limit, offset)
        }
    };
    let mut cursor = Cursor {
        lua,
        text,
        at: offset,
    };
    // Every value takes at least a byte, so the text holds no more
    // values than bytes after the offset.
    let most = limit.min(text.len().saturating_sub(offset));
    let mut values = Vec::new();
    while cursor.at < text.len() && values.len() < most {
        values.push(cursor.value()?);
    }
    if let Taking::Some { .. } = taking {
        let next = if cursor.at >= text.len() {
            -1
        } else {
            i64::try_from(cursor.at).unwrap_or(i64::MAX)
        };
        values.insert(0, Value::Integer(next));
    }
    Ok(MultiValue::from_vec(values))
}

/// Where unpacking is in its text.
struct Cursor<'text> {
    lua: &'text Lua,
    text: &'text [u8],
    at: usize,
}

impl Cursor<'_> {
    /// The next `count` bytes, consumed.
    fn take(&mut self, count: usize) -> mlua::Result<&[u8]> {
        let end = self
            .at
            .checked_add(count)
            .filter(|&end| end <= self.text.len());
        let taken = end.and_then(|end| self.text.get(self.at..end));
        let (Some(end), Some(taken)) = (end, taken) else {
            return Err(mlua::Error::RuntimeError(
                "Missing bytes in input.".to_owned(),
            ));
        };
        self.at = end;
        Ok(taken)
    }

    /// The next `N` bytes.
    fn array<const N: usize>(&mut self) -> mlua::Result<[u8; N]> {
        let taken = self.take(N)?;
        let mut out = [0; N];
        out.copy_from_slice(taken);
        Ok(out)
    }

    /// A length of `N` bytes.
    fn length<const N: usize>(&mut self) -> mlua::Result<usize> {
        let bytes = self.array::<N>()?;
        let mut wide = [0; 8];
        let start = 8_usize.saturating_sub(N);
        for (to, from) in wide.iter_mut().skip(start).zip(bytes) {
            *to = from;
        }
        Ok(usize::try_from(u64::from_be_bytes(wide)).unwrap_or(usize::MAX))
    }

    /// The next value.
    fn value(&mut self) -> mlua::Result<Value> {
        let [head] = self.array::<1>()?;
        Ok(match head {
            0x00..=0x7f => Value::Integer(i64::from(head)),
            0xe0..=0xff => Value::Integer(i64::from(i8::from_be_bytes([head]))),
            0xa0..=0xbf => self.string(usize::from(head & 0x1f))?,
            0x90..=0x9f => self.list(usize::from(head & 0x0f))?,
            0x80..=0x8f => self.map(usize::from(head & 0x0f))?,
            0xc0 => Value::Nil,
            0xc2 => Value::Boolean(false),
            0xc3 => Value::Boolean(true),
            0xca => Value::Number(f64::from(f32::from_be_bytes(self.array()?))),
            0xcb => Value::Number(f64::from_be_bytes(self.array()?)),
            0xcc => Value::Integer(i64::from(u8::from_be_bytes(self.array()?))),
            0xcd => Value::Integer(i64::from(u16::from_be_bytes(self.array()?))),
            0xce => Value::Integer(i64::from(u32::from_be_bytes(self.array()?))),
            0xcf => {
                let number = u64::from_be_bytes(self.array()?);
                i64::try_from(number).map_or_else(
                    |_| Value::Number(crate::convert::wide(number)),
                    Value::Integer,
                )
            }
            0xd0 => Value::Integer(i64::from(i8::from_be_bytes(self.array()?))),
            0xd1 => Value::Integer(i64::from(i16::from_be_bytes(self.array()?))),
            0xd2 => Value::Integer(i64::from(i32::from_be_bytes(self.array()?))),
            0xd3 => Value::Integer(i64::from_be_bytes(self.array()?)),
            0xd9 => {
                let length = self.length::<1>()?;
                self.string(length)?
            }
            0xda => {
                let length = self.length::<2>()?;
                self.string(length)?
            }
            0xdb => {
                let length = self.length::<4>()?;
                self.string(length)?
            }
            0xdc => {
                let length = self.length::<2>()?;
                self.list(length)?
            }
            0xdd => {
                let length = self.length::<4>()?;
                self.list(length)?
            }
            0xde => {
                let length = self.length::<2>()?;
                self.map(length)?
            }
            0xdf => {
                let length = self.length::<4>()?;
                self.map(length)?
            }
            _ => {
                return Err(mlua::Error::RuntimeError(
                    "Bad data format in input.".to_owned(),
                ));
            }
        })
    }

    /// A string of the next `length` bytes.
    fn string(&mut self, length: usize) -> mlua::Result<Value> {
        let lua = self.lua;
        let text = self.take(length)?;
        lua.create_string(text).map(Value::String)
    }

    /// A table of the next `length` values, from one.
    fn list(&mut self, length: usize) -> mlua::Result<Value> {
        let table = self.lua.create_table()?;
        for index in 1..=length {
            let value = self.value()?;
            table.raw_set(index, value)?;
        }
        Ok(Value::Table(table))
    }

    /// A table of the next `length` pairs.
    fn map(&mut self, length: usize) -> mlua::Result<Value> {
        let table = self.lua.create_table()?;
        for _ in 0..length {
            let key = self.value()?;
            let value = self.value()?;
            if !key.is_nil() {
                table.raw_set(key, value)?;
            }
        }
        Ok(Value::Table(table))
    }
}
