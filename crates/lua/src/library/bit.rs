//! `bit`, `LuaBitOp`: operations on numbers as 32-bit integers.

use mlua::{Lua, Table, Variadic};

/// `number` as `LuaBitOp` takes it: the low 32 bits of it rounded to the
/// nearest integer, ties to even, as adding 2^52 + 2^51 rounds it.
#[expect(
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "`LuaBitOp` takes the low word of the rounded double so, and no conversion but a cast keeps it"
)]
fn bits(number: f64) -> u32 {
    (number + 6_755_399_441_055_744.0).to_bits() as u32
}

/// `bits` as `LuaBitOp` gives it back: a signed 32-bit integer.
fn number(bits: u32) -> f64 {
    f64::from(i32::from_ne_bytes(bits.to_ne_bytes()))
}

/// The first of `numbers`, as bits.
fn first(numbers: &[f64]) -> mlua::Result<u32> {
    numbers.first().map(|&first| bits(first)).ok_or_else(|| {
        mlua::Error::RuntimeError("bad argument #1 (number expected, got no value)".to_owned())
    })
}

/// Folds `numbers` as bits with `fold`.
fn folded(numbers: &[f64], fold: fn(u32, u32) -> u32) -> mlua::Result<f64> {
    let start = first(numbers)?;
    Ok(number(
        numbers
            .iter()
            .skip(1)
            .map(|&next| bits(next))
            .fold(start, fold),
    ))
}

/// `shift` of the first of `numbers` by the second, its low five bits.
fn shifted(numbers: &[f64], shift: fn(u32, u32) -> u32) -> mlua::Result<f64> {
    let by = numbers.get(1).map_or(0, |&by| bits(by) & 31);
    Ok(number(shift(first(numbers)?, by)))
}

/// `bits` in `digits` hexadecimal digits, upper case when they are
/// negative, eight at most.
fn hex(bits: u32, digits: i32) -> String {
    let count = usize::try_from(digits.saturating_abs().min(8)).unwrap_or(8);
    let text = if digits.is_negative() {
        format!("{bits:08X}")
    } else {
        format!("{bits:08x}")
    };
    text.get(text.len().saturating_sub(count)..)
        .unwrap_or_default()
        .to_owned()
}

/// The library.
pub(super) fn library(lua: &Lua) -> mlua::Result<Table> {
    let library = lua.create_table()?;
    let unary = |op: fn(u32) -> u32| {
        lua.create_function(move |_, numbers: Variadic<f64>| Ok(number(op(first(&numbers)?))))
    };
    library.raw_set("tobit", unary(|bits| bits)?)?;
    library.raw_set("bnot", unary(|bits| !bits)?)?;
    library.raw_set("bswap", unary(u32::swap_bytes)?)?;
    let fold = |op: fn(u32, u32) -> u32| {
        lua.create_function(move |_, numbers: Variadic<f64>| folded(&numbers, op))
    };
    library.raw_set("band", fold(|a, b| a & b)?)?;
    library.raw_set("bor", fold(|a, b| a | b)?)?;
    library.raw_set("bxor", fold(|a, b| a ^ b)?)?;
    let shift = |op: fn(u32, u32) -> u32| {
        lua.create_function(move |_, numbers: Variadic<f64>| shifted(&numbers, op))
    };
    library.raw_set("lshift", shift(u32::wrapping_shl)?)?;
    library.raw_set("rshift", shift(u32::wrapping_shr)?)?;
    library.raw_set(
        "arshift",
        shift(|bits, by| {
            let signed = i32::from_ne_bytes(bits.to_ne_bytes()).wrapping_shr(by);
            u32::from_ne_bytes(signed.to_ne_bytes())
        })?,
    )?;
    library.raw_set("rol", shift(u32::rotate_left)?)?;
    library.raw_set("ror", shift(u32::rotate_right)?)?;
    library.raw_set(
        "tohex",
        lua.create_function(|_, numbers: Variadic<f64>| {
            let digits = numbers
                .get(1)
                .map_or(8, |&digits| i32::from_ne_bytes(bits(digits).to_ne_bytes()));
            Ok(hex(first(&numbers)?, digits))
        })?,
    )?;
    Ok(library)
}
