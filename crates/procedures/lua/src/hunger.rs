//! Whether a script was refused memory: a refusal must never go unseen,
//! though `pcall` or a Rust function of a library meets it, since a
//! kept state's run stands for a new one's only if none came.

use std::cell::Cell;

use mlua::Lua;

/// What a refused allocation raises in Lua.
pub(crate) const STARVED: &str = "not enough memory";

/// Whether an allocation a script asked for was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Starved {
    Never,
    Once,
}

/// Whether the script running in a state was refused an allocation, so
/// far: the state's application data while it runs.
struct Hunger(Cell<Starved>);

/// Starts noting refusals in `lua`, for the script about to run.
pub(crate) fn watch(lua: &Lua) {
    let _before = lua.set_app_data(Hunger(Cell::new(Starved::Never)));
}

/// Whether the script that ran in `lua` was refused, and stops noting.
pub(crate) fn watched(lua: &Lua) -> Starved {
    lua.remove_app_data::<Hunger>()
        .map_or(Starved::Never, |hunger| hunger.0.get())
}

/// `result`, noted in `lua` if it is a refused allocation.
pub(crate) fn noted<T>(lua: &Lua, result: mlua::Result<T>) -> mlua::Result<T> {
    if let Err(error) = &result
        && starved(error)
        && let Some(hunger) = lua.app_data_ref::<Hunger>()
    {
        hunger.0.set(Starved::Once);
    }
    result
}

/// Whether `error` is a refused allocation.
pub(crate) fn starved(error: &mlua::Error) -> bool {
    match error {
        mlua::Error::MemoryError(_) => true,
        mlua::Error::RuntimeError(message) => crate::untraced(message) == STARVED,
        mlua::Error::CallbackError { cause, .. } => starved(cause),
        mlua::Error::SyntaxError { .. } | _ => false,
    }
}
