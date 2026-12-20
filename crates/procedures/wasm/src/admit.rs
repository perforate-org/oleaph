//! The limits each core module of an app's component keeps, as the
//! Internet Computer sets them for a canister's module.

use wasmparser::{Parser, Payload};

/// The most bytes of code one module may hold.
const MOST_CODE: u64 = 12 << 20;

/// The most functions one module may declare, besides those it imports.
const MOST_FUNCTIONS: u32 = 50_000;

/// The most globals one module may declare, besides those it imports.
const MOST_GLOBALS: u32 = 1_000;

/// Which limit a component breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Unfit {
    /// It is no Wasm a parser reads.
    #[error("the body is not Wasm")]
    Malformed,
    /// A module holds this many bytes of code.
    #[error("a module holds {0} bytes of code, more than {MOST_CODE}")]
    Code(u64),
    /// A module declares this many functions.
    #[error("a module declares {0} functions, more than {MOST_FUNCTIONS}")]
    Functions(u32),
    /// A module declares this many globals.
    #[error("a module declares {0} globals, more than {MOST_GLOBALS}")]
    Globals(u32),
}

/// Whether every module `body` holds keeps the limits.
///
/// # Errors
///
/// The first limit one breaks, or [`Unfit::Malformed`].
pub(crate) fn admitted(body: &[u8]) -> Result<(), Unfit> {
    for payload in Parser::new(0).parse_all(body) {
        if let Some(unfit) = broken(&payload.map_err(|_| Unfit::Malformed)?) {
            return Err(unfit);
        }
    }
    Ok(())
}

/// The limit `payload`, a section of a module, breaks, if any.
fn broken(payload: &Payload<'_>) -> Option<Unfit> {
    if let Payload::CodeSectionStart { size, .. } = payload {
        return (u64::from(*size) > MOST_CODE).then(|| Unfit::Code(u64::from(*size)));
    }
    if let Payload::FunctionSection(functions) = payload {
        return (functions.count() > MOST_FUNCTIONS).then(|| Unfit::Functions(functions.count()));
    }
    if let Payload::GlobalSection(globals) = payload {
        return (globals.count() > MOST_GLOBALS).then(|| Unfit::Globals(globals.count()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{MOST_CODE, MOST_FUNCTIONS, MOST_GLOBALS, Unfit, admitted};

    /// A core module of `functions` functions, each `body` bytes of code
    /// long, and of `globals` globals.
    fn module(functions: u32, body: u32, globals: u32) -> Vec<u8> {
        let mut types = wasm_encoder::TypeSection::new();
        types.ty().function([], []);
        let mut declared = wasm_encoder::FunctionSection::new();
        let mut code = wasm_encoder::CodeSection::new();
        let mut function = wasm_encoder::Function::new([]);
        for _ in 0..body.saturating_sub(2) {
            let _nop = function.instruction(&wasm_encoder::Instruction::Nop);
        }
        let _ended = function.instruction(&wasm_encoder::Instruction::End);
        for _ in 0..functions {
            let _declared = declared.function(0);
            let _coded = code.function(&function);
        }
        let mut global = wasm_encoder::GlobalSection::new();
        for _ in 0..globals {
            let _global = global.global(
                wasm_encoder::GlobalType {
                    val_type: wasm_encoder::ValType::I32,
                    mutable: false,
                    shared: false,
                },
                &wasm_encoder::ConstExpr::i32_const(0),
            );
        }
        let mut module = wasm_encoder::Module::new();
        let _encoded = module
            .section(&types)
            .section(&declared)
            .section(&global)
            .section(&code);
        module.finish()
    }

    #[test]
    fn a_module_within_every_limit_is_admitted() {
        assert_eq!(admitted(&module(MOST_FUNCTIONS, 4, MOST_GLOBALS)), Ok(()));
        assert_eq!(admitted(include_bytes!("../tests/guest.wasm")), Ok(()));
        assert_eq!(admitted(include_bytes!("../tests/web-guest.wasm")), Ok(()));
    }

    #[test]
    fn a_module_past_a_limit_is_not() {
        assert_eq!(
            admitted(&module(MOST_FUNCTIONS + 1, 4, 0)),
            Err(Unfit::Functions(MOST_FUNCTIONS + 1))
        );
        assert_eq!(
            admitted(&module(1, 4, MOST_GLOBALS + 1)),
            Err(Unfit::Globals(MOST_GLOBALS + 1))
        );
        // One function of `body` bytes makes a code section 4 bytes
        // longer, with the count of functions and the function's length.
        let body = u32::try_from(MOST_CODE - 4).unwrap();
        assert_eq!(admitted(&module(1, body, 0)), Ok(()), "code at the limit");
        assert_eq!(
            admitted(&module(1, body + 1, 0)),
            Err(Unfit::Code(MOST_CODE + 1))
        );
        assert_eq!(admitted(b"not wasm"), Err(Unfit::Malformed));
    }
}
