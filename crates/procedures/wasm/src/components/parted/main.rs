//! The main module of a component, read to be parted.

use wasm_encoder::{
    EntityType, ExportKind, ExportSection, ImportSection, MemorySection, Module, ModuleType,
    RawSection,
};
use wasmparser::{
    BinaryReader, DataKind, ExternalKind, FuncType, Operator, Parser, Payload, TypeRef, ValType,
};

use super::super::depth;
use super::super::sections::Section;
use super::{IMAGE, MEMORY};

/// The section ids of a core module that parting reads or writes.
pub(super) mod core {
    pub(super) const CUSTOM: u8 = 0;
    pub(in super::super) const TYPE: u8 = 1;
    pub(in super::super) const IMPORT: u8 = 2;
    pub(in super::super) const FUNCTION: u8 = 3;
    pub(in super::super) const TABLE: u8 = 4;
    pub(in super::super) const MEMORY: u8 = 5;
    pub(in super::super) const GLOBAL: u8 = 6;
    pub(in super::super) const EXPORT: u8 = 7;
    pub(in super::super) const ELEMENT: u8 = 9;
    pub(in super::super) const CODE: u8 = 10;
    pub(in super::super) const DATA: u8 = 11;
    pub(in super::super) const DATA_COUNT: u8 = 12;
}

/// A main module that parts: what its type and its parts are made of.
pub(super) struct Main<'a> {
    /// Its sections but its memory, data and custom ones, with the name that
    /// [`depth`] adds.
    kept: Vec<Section<'a>>,
    /// Its data section: active segments into its memory, each at a
    /// constant offset.
    data: &'a [u8],
    /// Its one memory, which it defines.
    memory: wasmparser::MemoryType,
    types: Vec<FuncType>,
    imports: Vec<wasmparser::Import<'a>>,
    /// The type of each function it defines.
    functions: Vec<u32>,
    tables: Vec<wasmparser::TableType>,
    globals: Vec<wasmparser::GlobalType>,
    exports: Vec<wasmparser::Export<'a>>,
}

/// What a main module is read into, section by section.
#[derive(Default)]
struct Reading<'a> {
    kept: Vec<Section<'a>>,
    data: Option<&'a [u8]>,
    memories: Vec<wasmparser::MemoryType>,
    types: Vec<FuncType>,
    imports: Vec<wasmparser::Import<'a>>,
    functions: Vec<u32>,
    tables: Vec<wasmparser::TableType>,
    globals: Vec<wasmparser::GlobalType>,
    exports: Vec<wasmparser::Export<'a>>,
}

impl<'a> Main<'a> {
    /// The module `bytes`, if it parts: it defines its one memory, puts
    /// each segment of data into it at a constant offset, and never
    /// reads its data again.
    pub(super) fn read(bytes: &'a [u8]) -> Option<Self> {
        let mut reading = Reading::default();
        for payload in Parser::new(0).parse_all(bytes) {
            let payload = payload.ok()?;
            if let Some((id, range)) = payload.as_section() {
                let start = usize::try_from(range.start).ok()?;
                let end = usize::try_from(range.end).ok()?;
                reading.section(id, bytes.get(start..end)?);
            }
            reading.read(payload)?;
        }
        let [memory] = reading.memories.as_slice() else {
            return None;
        };
        Some(Self {
            kept: reading.kept,
            data: reading.data?,
            memory: *memory,
            types: reading.types,
            imports: reading.imports,
            functions: reading.functions,
            tables: reading.tables,
            globals: reading.globals,
            exports: reading.exports,
        })
    }

    /// The ids of its sections but its memory, data and what is custom.
    pub(super) fn ids(&self) -> impl Iterator<Item = u8> {
        self.kept
            .iter()
            .copied()
            .map(Section::id)
            .filter(|id| *id != core::CUSTOM)
    }

    /// Its memory, as what shares it imports it.
    pub(super) fn shared_memory(&self) -> wasm_encoder::MemoryType {
        shared(self.memory)
    }

    /// How many functions it takes from the host, if it takes nothing else and
    /// none of its types names another, by a number that would not hold in a
    /// module of other types.
    pub(super) fn hosts(&self) -> Option<u32> {
        let functions = |import: &wasmparser::Import<'_>| matches!(import.ty, TypeRef::Func(_));
        let plain = |ty: &FuncType| {
            let mut types = ty.params().iter().chain(ty.results());
            types.all(|of| !matches!(of, ValType::Ref(to) if to.type_index().is_some()))
        };
        let only = self.imports.iter().all(functions) && self.types.iter().all(plain);
        only.then(|| u32::try_from(self.imports.len()).ok())?
    }

    /// The function `number` of the host: the module and the name that it is
    /// imported by.
    pub(super) fn host(&self, number: u32) -> Option<(&'a str, &'a str)> {
        let import = self.imports.get(usize::try_from(number).ok()?)?;
        Some((import.module, import.name))
    }

    /// The type of `function`.
    pub(super) fn type_of(&self, function: u32) -> Option<u32> {
        let EntityType::Function(ty) = self.exported(ExternalKind::Func, function)? else {
            return None;
        };
        Some(ty)
    }

    /// The type of a function that takes and returns nothing.
    pub(super) fn nothing(&self) -> Option<u32> {
        let nothing = |ty: &FuncType| ty.params().is_empty() && ty.results().is_empty();
        u32::try_from(self.types.iter().position(nothing)?).ok()
    }

    /// What a function of the type `ty` takes and returns.
    pub(super) fn signature(&self, ty: u32) -> Option<Signature> {
        signature(self.types.get(usize::try_from(ty).ok()?)?)
    }

    /// The type of a module that has its types.
    pub(super) fn typed(&self) -> Option<ModuleType> {
        let mut typed = ModuleType::new();
        for function in &self.types {
            let (params, results) = signature(function)?;
            typed.ty().function(params, results);
        }
        Some(typed)
    }

    /// The functions that it exports.
    pub(super) fn shown(&self) -> impl Iterator<Item = u32> {
        self.exports
            .iter()
            .filter(|export| export.kind == ExternalKind::Func)
            .map(|export| export.index)
    }

    /// Its section `id`, to be read.
    pub(super) fn section(&self, id: u8) -> Option<BinaryReader<'a>> {
        self.found(id).map(Section::reader)
    }

    /// Its section `id`, as it was written.
    pub(super) fn raw(&self, id: u8) -> Option<RawSection<'a>> {
        self.found(id).map(Section::raw)
    }

    fn found(&self, id: u8) -> Option<Section<'a>> {
        let mut kept = self.kept.iter().copied();
        kept.find(|section| section.id() == id)
    }

    /// The code: the module, its memory imported, without its data.
    pub(super) fn code(&self) -> Option<Vec<u8>> {
        // Sections come in order: with no import section, the memory's
        // import would need one ahead of the rest.
        if !self.kept.iter().any(|section| section.id() == core::IMPORT) {
            return None;
        }
        let imports = self.imports()?;
        let mut code = Module::new();
        for section in &self.kept {
            if section.id() == core::IMPORT {
                let _added = code.section(&imports);
            } else {
                let _added = code.section(&section.raw());
            }
        }
        Some(code.finish())
    }

    /// What the code imports: what the module imports, then the memory.
    fn imports(&self) -> Option<ImportSection> {
        let mut imports = ImportSection::new();
        for import in &self.imports {
            let _imported = imports.import(import.module, import.name, entity(import.ty)?);
        }
        let _imported = imports.import(IMAGE, MEMORY, shared(self.memory));
        Some(imports)
    }

    /// The code's type, as the component imports it.
    pub(super) fn ty(&self) -> Option<ModuleType> {
        let mut ty = self.typed()?;
        for import in &self.imports {
            let _imported = ty.import(import.module, import.name, entity(import.ty)?);
        }
        let _imported = ty.import(IMAGE, MEMORY, EntityType::Memory(shared(self.memory)));
        for export in &self.exports {
            let _exported = ty.export(export.name, self.exported(export.kind, export.index)?);
        }
        Some(ty)
    }

    /// The type of what it exports of `kind` at `index`.
    fn exported(&self, kind: ExternalKind, index: u32) -> Option<EntityType> {
        let index = usize::try_from(index).ok()?;
        match kind {
            ExternalKind::Func | ExternalKind::FuncExact => self.own(
                index,
                |ty| matches!(ty, TypeRef::Func(_) | TypeRef::FuncExact(_)),
                |defined| {
                    self.functions
                        .get(defined)
                        .copied()
                        .map(EntityType::Function)
                },
            ),
            ExternalKind::Table => self.own(
                index,
                |ty| matches!(ty, TypeRef::Table(_)),
                |defined| table(*self.tables.get(defined)?).map(EntityType::Table),
            ),
            ExternalKind::Memory => (index == 0).then(|| EntityType::Memory(shared(self.memory))),
            ExternalKind::Global => self.own(
                index,
                |ty| matches!(ty, TypeRef::Global(_)),
                |defined| global(*self.globals.get(defined)?).map(EntityType::Global),
            ),
            ExternalKind::Tag => None,
        }
    }

    /// The type of the `index`th of what `kind` matches: of what it
    /// imports so, then of what it defines, `defined` saying the type of
    /// its own by their index.
    fn own(
        &self,
        index: usize,
        kind: fn(&TypeRef) -> bool,
        defined: impl FnOnce(usize) -> Option<EntityType>,
    ) -> Option<EntityType> {
        let mut imported = self.imports.iter().filter(|import| kind(&import.ty));
        let count = imported.clone().count();
        match index.checked_sub(count) {
            Some(own) => defined(own),
            None => entity(imported.nth(index)?.ty),
        }
    }

    /// The image: a module that defines the memory, with the data in it,
    /// and exports it.
    pub(super) fn image(&self) -> Module {
        let mut image = Module::new();
        let mut memories = MemorySection::new();
        let _defined = memories.memory(memory(self.memory));
        let mut exports = ExportSection::new();
        let _exported = exports.export(MEMORY, ExportKind::Memory, 0);
        let _added = image
            .section(&memories)
            .section(&exports)
            .section(&RawSection {
                id: core::DATA,
                data: self.data,
            });
        image
    }
}

impl<'a> Reading<'a> {
    /// Takes the section `id` of the module, `bytes`: the data apart, and
    /// none of the memory, the data count or what is custom but the name
    /// that [`depth`] adds.
    fn section(&mut self, id: u8, bytes: &'a [u8]) {
        match id {
            core::DATA => self.data = Some(bytes),
            // What a trap is told by.
            core::CUSTOM if depth::is_name(bytes) => self.kept.push(Section::new(id, bytes)),
            core::CUSTOM | core::MEMORY | core::DATA_COUNT => {}
            _ => self.kept.push(Section::new(id, bytes)),
        }
    }

    /// Reads what `payload` says of the module, if it may part.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the other sections of a module say nothing of whether it parts"
    )]
    fn read(&mut self, payload: Payload<'a>) -> Option<()> {
        match payload {
            Payload::TypeSection(types) => {
                for ty in types.into_iter_err_on_gc_types() {
                    self.types.push(ty.ok()?);
                }
            }
            Payload::ImportSection(imports) => {
                for import in imports.into_imports() {
                    let import = import.ok()?;
                    // A memory it imports is not its own to part.
                    let _not_a_memory = entity(import.ty)?;
                    self.imports.push(import);
                }
            }
            Payload::FunctionSection(functions) => {
                for function in functions {
                    self.functions.push(function.ok()?);
                }
            }
            Payload::TableSection(tables) => {
                for table in tables {
                    self.tables.push(table.ok()?.ty);
                }
            }
            Payload::MemorySection(memories) => {
                for memory in memories {
                    self.memories.push(memory.ok()?);
                }
            }
            Payload::GlobalSection(globals) => {
                for global in globals {
                    self.globals.push(global.ok()?.ty);
                }
            }
            Payload::ExportSection(exports) => {
                for export in exports {
                    self.exports.push(export.ok()?);
                }
            }
            Payload::DataSection(data) => {
                for segment in data {
                    constant(&segment.ok()?.kind)?;
                }
            }
            Payload::CodeSectionEntry(body) => reads_no_data(&body)?,
            _ => {}
        }
        Some(())
    }
}

/// `Some` if the function `body` never reads the module's data again.
fn reads_no_data(body: &wasmparser::FunctionBody<'_>) -> Option<()> {
    let mut operators = body.get_operators_reader().ok()?;
    while !operators.eof() {
        let operator = operators.read().ok()?;
        if matches!(
            operator,
            Operator::MemoryInit { .. } | Operator::DataDrop { .. }
        ) {
            return None;
        }
    }
    Some(())
}

/// `Some` if a segment of `kind` goes into memory 0 at a constant offset.
fn constant(kind: &DataKind<'_>) -> Option<()> {
    let DataKind::Active {
        memory_index: 0,
        offset_expr,
    } = kind
    else {
        return None;
    };
    let mut operators = offset_expr.get_operators_reader();
    matches!(operators.read().ok()?, Operator::I32Const { .. }).then_some(())
}

fn entity(ty: TypeRef) -> Option<EntityType> {
    Some(match ty {
        TypeRef::Func(index) | TypeRef::FuncExact(index) => EntityType::Function(index),
        TypeRef::Table(ty) => EntityType::Table(table(ty)?),
        TypeRef::Global(ty) => EntityType::Global(global(ty)?),
        TypeRef::Memory(_) | TypeRef::Tag(_) => return None,
    })
}

/// What a function takes and returns.
type Signature = (Vec<wasm_encoder::ValType>, Vec<wasm_encoder::ValType>);

fn signature(ty: &FuncType) -> Option<Signature> {
    let of = |types: &[ValType]| {
        let encoded = types.iter().copied().map(wasm_encoder::ValType::try_from);
        encoded.collect::<Result<_, _>>().ok()
    };
    Some((of(ty.params())?, of(ty.results())?))
}

fn table(ty: wasmparser::TableType) -> Option<wasm_encoder::TableType> {
    wasm_encoder::TableType::try_from(ty).ok()
}

pub(super) fn global(ty: wasmparser::GlobalType) -> Option<wasm_encoder::GlobalType> {
    wasm_encoder::GlobalType::try_from(ty).ok()
}

fn memory(ty: wasmparser::MemoryType) -> wasm_encoder::MemoryType {
    wasm_encoder::MemoryType::from(ty)
}

/// The memory `ty` as the code imports it: of any size to start with, so
/// apps that start with more or less of it share their code.
fn shared(ty: wasmparser::MemoryType) -> wasm_encoder::MemoryType {
    wasm_encoder::MemoryType {
        minimum: 0,
        ..memory(ty)
    }
}
