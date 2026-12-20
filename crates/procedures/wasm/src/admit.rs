//! Whether each core module of an app's component is within the sizes
//! its namespace sets, as the Internet Computer bounds a canister's
//! module.

use oleaph_storage::{Measure, Sizes, Unadmitted};
use wasmparser::{Parser, Payload};

/// Whether every module `body` holds is within `sizes`.
///
/// # Errors
///
/// [`Unadmitted::Exceeds`] for the first size one is past, or
/// [`Unadmitted::Unfit`] when `body` is not Wasm.
pub(crate) fn admitted(body: &[u8], sizes: &Sizes) -> Result<(), Unadmitted> {
    for payload in Parser::new(0).parse_all(body) {
        let payload = payload.map_err(|_| Unadmitted::Unfit("the body is not Wasm".to_owned()))?;
        if let Some(measured) = measure(&payload) {
            sizes.admit(measured)?;
        }
    }
    Ok(())
}

/// What `payload`, a section of a module, measures, if it is one that is
/// bounded.
fn measure(payload: &Payload<'_>) -> Option<Measure> {
    if let Payload::CodeSectionStart { size, .. } = payload {
        return Some(Measure::Code(u64::from(*size)));
    }
    if let Payload::FunctionSection(functions) = payload {
        return Some(Measure::Functions(u64::from(functions.count())));
    }
    if let Payload::GlobalSection(globals) = payload {
        return Some(Measure::Globals(u64::from(globals.count())));
    }
    None
}

#[cfg(test)]
mod tests {
    use oleaph_storage::{Sizes, Unadmitted};

    use super::admitted;

    /// Sizes small enough to build modules at and past them.
    fn small() -> Sizes {
        "body 1000000 code 100 functions 3 globals 2"
            .parse()
            .unwrap()
    }

    /// Whether `body` is within [`small`] sizes, and what it says if not.
    fn judged(body: &[u8]) -> Result<(), String> {
        admitted(body, &small()).map_err(|unadmitted| unadmitted.to_string())
    }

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
    fn a_module_within_every_size_is_admitted() {
        assert_eq!(judged(&module(3, 4, 2)), Ok(()));
        let sizes = Sizes::DEFAULT;
        for guest in [
            &include_bytes!("../tests/guest.wasm")[..],
            include_bytes!("../tests/web-guest.wasm"),
        ] {
            assert_eq!(admitted(guest, &sizes), Ok(()));
        }
    }

    #[test]
    fn a_module_past_a_size_is_not() {
        assert_eq!(
            judged(&module(4, 4, 0)),
            Err("a module declares 4 functions, more than 3".to_owned())
        );
        assert_eq!(
            judged(&module(1, 4, 3)),
            Err("a module declares 3 globals, more than 2".to_owned())
        );
        // One function `module` makes of `body` bytes makes a code
        // section a byte longer, with the count of functions.
        assert_eq!(judged(&module(1, 99, 0)), Ok(()), "code at the size");
        assert_eq!(
            judged(&module(1, 100, 0)),
            Err("a module holds 101 bytes of code, more than 100".to_owned())
        );
        assert!(matches!(
            admitted(b"not wasm", &small()),
            Err(Unadmitted::Unfit(_))
        ));
    }
}
