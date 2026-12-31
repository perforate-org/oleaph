//! How deep the functions of a component may call each other, counted by
//! the component itself.
//!
//! An engine stops a call whose stack is full, but how many calls fill it
//! is the machine's: a function takes as much of it as its compiled code
//! needs, which differs between `x86-64` and `arm64` and from one release
//! of the engine to the next. A call that fits on one replica and not on
//! another writes on the one and not on the other, and burns more fuel
//! there.
//!
//! So each function is given a weight, which its Wasm alone says, and each
//! module a global that holds what is left of its share of [`MOST`](crate::limits::MOST). A
//! function takes its weight from it as it begins and gives it back as it
//! ends; the one that finds too little left traps, on every machine at the
//! same call. The stack of the machine is so much larger ([`Limits`](crate::limits::Limits)) that it
//! is never what stops a call.
//!
//! A function of no calls is left as it is, unless it is large: it is the
//! last on the stack, which has room for one such.

mod module;
mod shares;
mod weight;

use wasm_encoder::{NameMap, NameSection};
use wasmtime::{Trap, WasmBacktrace};

/// The function that a call which goes too deep ends in, which every module
/// has: its name in a backtrace.
const TOO_DEEP: &str = "oleaph:too-deep";

/// A body whose calls cannot be counted: no component compiles from it
/// either.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Uncounted {
    /// Not Wasm, or none that is valid.
    #[error(transparent)]
    Invalid(#[from] wasmparser::Error),
    /// Its sections do not fit it.
    #[error("the sections of a component do not fit it")]
    Torn,
    /// Wasm of a kind the engine does not take.
    #[error("a component holds what the engine does not take: {0}")]
    Unknown(#[from] wasm_encoder::reencode::Error),
}

/// The component `body`, counting how deep its functions call each other.
///
/// # Errors
///
/// When `body` is no component, or one that is not valid.
pub(crate) fn counted(body: &[u8]) -> Result<Vec<u8>, Uncounted> {
    shares::Tree::of(body)?.counted()
}

/// Whether `error` is that of a call that went too deep: for its own count,
/// or, in the code of the host, for the machine.
pub(crate) fn is_too_deep(error: &wasmtime::Error) -> bool {
    match error.downcast_ref::<Trap>() {
        Some(Trap::StackOverflow) => true,
        Some(Trap::UnreachableCodeReached) => {
            let trace = error.downcast_ref::<WasmBacktrace>();
            let last = trace.and_then(|trace| trace.frames().first());
            last.and_then(wasmtime::FrameInfo::func_name) == Some(TOO_DEEP)
        }
        _ => false,
    }
}

/// The custom section that names `function` as the one that a call which goes too
/// deep ends in.
pub(super) fn named(function: u32) -> NameSection {
    let mut functions = NameMap::new();
    functions.append(function, TOO_DEEP);
    let mut names = NameSection::new();
    names.functions(&functions);
    names
}

/// Whether the custom section `bytes` is the one that [`counted`] adds to
/// each module: it names the function that a call which goes too deep ends in.
pub(super) fn is_name(bytes: &[u8]) -> bool {
    bytes.ends_with(TOO_DEEP.as_bytes())
}

#[cfg(test)]
mod tests;
