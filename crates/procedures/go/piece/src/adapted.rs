//! The app's core module, made to go with the adapter from WASI preview 1 to 2, and its data drawn
//! together.

use std::error::Error;

use wasm_encoder::reencode::{Reencode as _, RoundtripReencoder};
use wasm_encoder::{
    BlockType, CodeSection, ConstExpr, DataSection, ExportKind, ExportSection, Function,
    FunctionSection, GlobalSection, GlobalType, Module, RawSection, TypeSection, ValType,
};
use wasmparser::{DataKind, DataSectionReader, Operator, Parser, Payload, TypeRef};

use crate::Failure;

/// What the adapter asks an app for memory with. Without it, it would call the allocator of Go, which
/// is not ready to answer in the midst of what the adapter is called for.
const REALLOC: &str = "cabi_realloc_adapter";
/// The bytes that the app keeps for the adapter, as the package `oleaph` says.
const ROOM: i32 = 192 << 10;
/// What the app exports for the build alone.
const FOR_BUILD: &str = "oleaph_";

/// `core`, handing the adapter the memory at `room`.
pub(crate) fn adapted(core: &[u8], room: i32) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut same = RoundtripReencoder;
    let mut module = Module::new();
    let (mut types, mut imported, mut defined, mut globals) = (0, 0, 0, 0);
    let mut code = CodeSection::new();
    for payload in Parser::new(0).parse_all(core) {
        match payload? {
            Payload::TypeSection(read) => {
                types = read.count();
                let mut section = TypeSection::new();
                same.parse_type_section(&mut section, read)?;
                section.ty().function([ValType::I32; 4], [ValType::I32]);
                let _added = module.section(&section);
            }
            Payload::FunctionSection(read) => {
                defined = read.count();
                let mut section = FunctionSection::new();
                same.parse_function_section(&mut section, read)?;
                let _added = module.section(section.function(types));
            }
            Payload::GlobalSection(read) => {
                globals = read.count();
                let mut section = GlobalSection::new();
                same.parse_global_section(&mut section, read)?;
                let next = GlobalType {
                    val_type: ValType::I32,
                    mutable: true,
                    shared: false,
                };
                let _added = module.section(section.global(next, &ConstExpr::i32_const(room)));
            }
            Payload::ExportSection(read) => {
                let mut section = ExportSection::new();
                let mut exports = read.into_iter().collect::<Result<Vec<_>, _>>()?;
                exports.retain(|export| !export.name.starts_with(FOR_BUILD));
                for export in exports {
                    same.parse_export(&mut section, export)?;
                }
                let _added =
                    module.section(section.export(REALLOC, ExportKind::Func, imported + defined));
            }
            Payload::CodeSectionStart { .. } => {}
            Payload::CodeSectionEntry(body) => {
                let _added = code.raw(body.as_bytes());
                if code.len() == defined {
                    let _added = module.section(code.function(&realloc(globals, room)));
                }
            }
            Payload::DataSection(read) => {
                let _added = module.section(&together(read)?);
            }
            Payload::DataCountSection { .. } => {
                return Err(Failure::State("it reads its data again").into());
            }
            Payload::ImportSection(read) => {
                for import in read.clone().into_imports() {
                    imported += u32::from(matches!(import?.ty, TypeRef::Func(_)));
                }
                copied(&mut module, core, 2, read.range())?;
            }
            other => {
                if let Some((id, range)) = other.as_section() {
                    copied(&mut module, core, id, range)?;
                }
            }
        }
    }
    Ok(module.finish())
}

fn copied(
    module: &mut Module,
    core: &[u8],
    id: u8,
    range: std::ops::Range<u64>,
) -> Result<(), Box<dyn Error>> {
    let range = usize::try_from(range.start)?..usize::try_from(range.end)?;
    let data = core.get(range).ok_or(Failure::State("a section"))?;
    let _added = module.section(&RawSection { id, data });
    Ok(())
}

/// The function that hands out what is next in the room, aligned: `next` is the global that says where
/// that is. It frees nothing, as nothing outlives a call, and traps past the room.
fn realloc(next: u32, room: i32) -> Function {
    let (align, size, at) = (2, 3, 4);
    let mut function = Function::new([(1, ValType::I32)]);
    let _written = function
        .instructions()
        .global_get(next)
        .local_get(align)
        .i32_add()
        .i32_const(1)
        .i32_sub()
        .i32_const(0)
        .local_get(align)
        .i32_sub()
        .i32_and()
        .local_tee(at)
        .local_get(size)
        .i32_add()
        .global_set(next)
        .global_get(next)
        .i32_const(room + ROOM)
        .i32_gt_u()
        .if_(BlockType::Empty)
        .unreachable()
        .end()
        .local_get(at)
        .end();
    function
}

/// The most segments of data: Wasm allows 100,000, and each is read as the app is.
const MOST_SEGMENTS: usize = 20_000;
/// The zeroes between two segments that take no more room than a segment's own head does.
const HEAD: usize = 8;

/// The data `read`, segments with few zeroes between them made one: as few as leave
/// [`MOST_SEGMENTS`].
fn together(read: DataSectionReader<'_>) -> Result<DataSection, Box<dyn Error>> {
    let mut segments = Vec::new();
    for segment in read {
        let segment = segment?;
        let offset = match segment.kind {
            // Nothing reads it: that would take a count of the data.
            DataKind::Passive => continue,
            DataKind::Active { offset_expr, .. } => offset_expr.get_operators_reader().read()?,
        };
        let Operator::I32Const { value } = offset else {
            return Err(Failure::State("where its data goes").into());
        };
        let at = usize::try_from(value.cast_unsigned())?;
        segments.push((at, segment.data));
    }
    segments.sort_by_key(|(at, _)| *at);
    let mut zeroes = HEAD;
    loop {
        let mut joined: Vec<(usize, Vec<u8>)> = Vec::new();
        for (at, data) in &segments {
            match joined.last_mut() {
                Some((start, held)) if at.saturating_sub(*start + held.len()) <= zeroes => {
                    held.resize(at.saturating_sub(*start), 0);
                    held.extend_from_slice(data);
                }
                _ => joined.push((*at, data.to_vec())),
            }
        }
        if joined.len() <= MOST_SEGMENTS {
            let mut section = DataSection::new();
            for (at, held) in joined {
                let at = u32::try_from(at)?.cast_signed();
                let _added = section.active(0, &ConstExpr::i32_const(at), held);
            }
            return Ok(section);
        }
        zeroes = zeroes.saturating_mul(2);
    }
}
