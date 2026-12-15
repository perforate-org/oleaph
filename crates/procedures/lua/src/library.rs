//! The libraries Redis gives scripts beyond Lua's own: `bit`, `cjson`
//! and `cmsgpack`, as Redis 7.2 builds them.

mod bit;
mod json;
mod pack;

use mlua::{FromLuaMulti, IntoLuaMulti, Lua, Table};

/// Their names.
pub(crate) const NAMES: [&str; 3] = ["bit", "cjson", "cmsgpack"];

/// Sets each in `globals`.
pub(crate) fn install(lua: &Lua, globals: &Table) -> mlua::Result<()> {
    globals.raw_set("bit", bit::library(lua)?)?;
    globals.raw_set("cjson", json::library(lua)?)?;
    globals.raw_set("cmsgpack", pack::library(lua)?)
}

/// A function of `body`, whose refused allocations are noted as a
/// script's own are.
fn function<A, R>(
    lua: &Lua,
    body: impl Fn(&Lua, A) -> mlua::Result<R> + 'static,
) -> mlua::Result<mlua::Function>
where
    A: FromLuaMulti,
    R: IntoLuaMulti,
{
    lua.create_function(move |state, args| crate::hunger::noted(state, body(state, args)))
}

#[cfg(test)]
mod tests;
