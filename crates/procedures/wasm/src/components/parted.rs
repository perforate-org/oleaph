//! Components parted from the code they share.
//!
//! Apps built on one engine, as every app the JS SDK builds is built on
//! the same JavaScript engine, differ only in what their main module
//! holds in memory: its code, some 8 MiB of Wasm and 48 MB once
//! compiled, is byte for byte the same. Compiled whole, each app takes
//! twenty seconds and its own copy of that code.
//!
//! So a component is parted, when its main module allows it, into
//!
//! - its *code*: the main module with neither its memory nor its data,
//!   importing the memory instead, named by the hash of its bytes; the
//!   host compiles it once and gives it to every component that imports
//!   it by that name;
//! - the *component*: the rest, where the main module is imported, and
//!   an *image* module defines the memory with the main module's data in
//!   it, instantiated first and handed to the code.
//!
//! The memory is the image's: wasmtime maps its data copy-on-write, so
//! an instance starts as fast as one of the whole component, and the
//! code runs the same instructions, burning the same fuel.
//!
//! A component parts only when nothing it holds could see the change of
//! where its modules and instances are numbered: otherwise it is compiled
//! whole, as before.

use wasm_encoder::reencode::{Reencode, ReencodeComponent};
use wasm_encoder::{
    Component, ComponentAliasSection, ComponentExportSection, ComponentImportSection,
    ComponentInstanceSection, ComponentTypeRef, CoreTypeSection, EntityType, ExportKind,
    ExportSection, ImportSection, InstanceSection, MemorySection, Module, ModuleArg, ModuleSection,
    ModuleType, RawSection,
};
use wasmparser::{
    BinaryReader, ComponentAlias, ComponentAliasSectionReader, ComponentExportSectionReader,
    ComponentExternalKind, ComponentInstanceSectionReader, ComponentOuterAliasKind, DataKind,
    ExternalKind, FuncType, Instance, InstanceSectionReader, Operator, Parser, Payload, TypeRef,
};

/// The section ids of a component this reads or writes.
mod id {
    pub(super) const CUSTOM: u8 = 0;
    pub(super) const CORE_MODULE: u8 = 1;
    pub(super) const CORE_INSTANCE: u8 = 2;
    pub(super) const CORE_TYPE: u8 = 3;
    pub(super) const COMPONENT: u8 = 4;
    pub(super) const INSTANCE: u8 = 5;
    pub(super) const ALIAS: u8 = 6;
    pub(super) const EXPORT: u8 = 11;
}

/// The section ids of a core module this reads or writes.
mod core {
    pub(super) const CUSTOM: u8 = 0;
    pub(super) const IMPORT: u8 = 2;
    pub(super) const MEMORY: u8 = 5;
    pub(super) const DATA: u8 = 11;
    pub(super) const DATA_COUNT: u8 = 12;
}

/// What the code imports its memory as, and what the component hands it
/// in: the image's instance.
const IMAGE: &str = "oleaph-image";
const MEMORY: &str = "memory";

/// A component parted from its code.
#[derive(Debug)]
pub(crate) struct Parted {
    code: Vec<u8>,
    name: String,
    component: Vec<u8>,
}

impl Parted {
    /// `body` parted, if its main module allows it.
    pub(crate) fn of(body: &[u8]) -> Option<Self> {
        let sections = sections(body)?;
        let at = sections
            .iter()
            .position(|section| section.id == id::CORE_MODULE)?;
        let (before, after) = sections.split_at(at);
        let (main, after) = after.split_first()?;
        if !before.iter().all(Section::numbers_no_module)
            || !after.iter().all(Section::sees_shift_alike)
        {
            return None;
        }
        let main = Main::read(main.bytes)?;
        let code = main.code()?;
        let name = format!("oleaph-code-h{}", blake3::hash(&code).to_hex());
        let component = main.component(before, after, &name)?;
        Some(Self {
            code,
            name,
            component,
        })
    }

    /// The code: a core module.
    pub(crate) fn code(&self) -> &[u8] {
        &self.code
    }

    /// What the component imports the code as: the same for the same code.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The component that imports the code.
    pub(crate) fn component(&self) -> &[u8] {
        &self.component
    }
}

/// A section of a component, as it is in its bytes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Section<'a> {
    id: u8,
    bytes: &'a [u8],
}

impl<'a> Section<'a> {
    fn reader(self) -> BinaryReader<'a> {
        BinaryReader::new(self.bytes, 0)
    }

    /// What it holds, if it is a custom section: its name first.
    pub(super) fn custom(self) -> Option<&'a [u8]> {
        (self.id == id::CUSTOM).then_some(self.bytes)
    }

    const fn raw(self) -> RawSection<'a> {
        RawSection {
            id: self.id,
            data: self.bytes,
        }
    }

    /// Whether it adds no core module or core type ahead of the main
    /// module, which would number it past 0. With no core type, it
    /// imports no module either, a module's type being one.
    fn numbers_no_module(&self) -> bool {
        match self.id {
            id::CORE_MODULE | id::CORE_TYPE | id::COMPONENT => false,
            id::ALIAS => aliases_no_module(self.reader()),
            _ => true,
        }
    }

    /// Whether it is past the main module and either renumbered here or
    /// numbers nothing that moves: no core type, and no component that
    /// reaches out to a core module. With no core type, it imports no
    /// module either, a module's type being one.
    fn sees_shift_alike(&self) -> bool {
        match self.id {
            id::CORE_TYPE => false,
            id::COMPONENT => reaches_no_module(self.bytes),
            _ => true,
        }
    }
}

/// Whether the aliases `reader` reads add no core module.
fn aliases_no_module(reader: BinaryReader<'_>) -> bool {
    ComponentAliasSectionReader::new(reader).is_ok_and(|aliases| {
        aliases.into_iter().all(|alias| {
            alias.is_ok_and(|alias| match alias {
                ComponentAlias::InstanceExport { kind, .. } => {
                    kind != ComponentExternalKind::Module
                }
                ComponentAlias::CoreInstanceExport { .. } => true,
                ComponentAlias::Outer { kind, .. } => kind != ComponentOuterAliasKind::CoreModule,
            })
        })
    })
}

/// Whether the nested component `bytes` aliases no core module outside
/// it.
fn reaches_no_module(bytes: &[u8]) -> bool {
    Parser::new(0)
        .parse_all(bytes)
        .all(|payload| match payload {
            Ok(Payload::ComponentAliasSection(aliases)) => aliases.into_iter().all(|alias| {
                alias.is_ok_and(|alias| {
                    !matches!(
                        alias,
                        ComponentAlias::Outer {
                            kind: ComponentOuterAliasKind::CoreModule,
                            ..
                        }
                    )
                })
            }),
            Ok(_) => true,
            Err(_) => false,
        })
}

/// The sections of the component `bytes`, if it is one.
pub(super) fn sections(bytes: &[u8]) -> Option<Vec<Section<'_>>> {
    let mut reader = BinaryReader::new(bytes, 0);
    let _header = reader.read_bytes(8).ok()?;
    let mut sections = Vec::new();
    while !reader.eof() {
        let id = reader.read_u8().ok()?;
        let size = reader.read_var_u32().ok()?;
        let section = reader.read_bytes(usize::try_from(size).ok()?).ok()?;
        sections.push(Section { id, bytes: section });
    }
    Some(sections)
}

/// A main module that parts: what its type and its parts are made of.
struct Main<'a> {
    /// Its sections but its memory, data and custom ones.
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
    fn read(bytes: &'a [u8]) -> Option<Self> {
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

    /// The code: the module, its memory imported, without its data.
    fn code(&self) -> Option<Vec<u8>> {
        // Sections come in order: with no import section, the memory's
        // import would need one ahead of the rest.
        if !self.kept.iter().any(|section| section.id == core::IMPORT) {
            return None;
        }
        let imports = self.imports()?;
        let mut code = Module::new();
        for section in &self.kept {
            if section.id == core::IMPORT {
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
    fn ty(&self) -> Option<ModuleType> {
        let mut ty = ModuleType::new();
        for function in &self.types {
            ty.ty().function(
                function
                    .params()
                    .iter()
                    .copied()
                    .map(val_type)
                    .collect::<Option<Vec<_>>>()?,
                function
                    .results()
                    .iter()
                    .copied()
                    .map(val_type)
                    .collect::<Option<Vec<_>>>()?,
            );
        }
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
    fn image(&self) -> Module {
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

    /// The component, the sections `before` and `after` the main module
    /// around the code imported as `name` and the image.
    fn component(
        &self,
        before: &[Section<'_>],
        after: &[Section<'_>],
        name: &str,
    ) -> Option<Vec<u8>> {
        let mut component = Component::new();
        for section in before {
            let _added = component.section(&section.raw());
        }
        let mut types = CoreTypeSection::new();
        types.ty().module(&self.ty()?);
        let mut imports = ComponentImportSection::new();
        let _imported = imports.import(name, ComponentTypeRef::Module(0));
        // The image is module 1 and instance 0: each module and instance
        // after it moves up by one.
        let image = self.image();
        let mut instances = InstanceSection::new();
        let _instantiated = instances.instantiate(1, std::iter::empty::<(&str, ModuleArg)>());
        let _added = component
            .section(&types)
            .section(&imports)
            .section(&ModuleSection(&image))
            .section(&instances);
        for &section in after {
            renumbered(&mut component, section)?;
        }
        Some(component.finish())
    }
}

impl<'a> Reading<'a> {
    /// Takes the section `id` of the module, `bytes`: the data apart, and
    /// none of the memory, the data count or what is custom.
    fn section(&mut self, id: u8, bytes: &'a [u8]) {
        match id {
            core::DATA => self.data = Some(bytes),
            core::CUSTOM | core::MEMORY | core::DATA_COUNT => {}
            _ => self.kept.push(Section { id, bytes }),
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

/// Adds `section`, from past the main module, to `component`, each module
/// and instance it names moved up by one past the image's.
fn renumbered(component: &mut Component, section: Section<'_>) -> Option<()> {
    let mut moved = Moved;
    match section.id {
        id::CORE_INSTANCE => {
            let mut instances = InstanceSection::new();
            for instance in InstanceSectionReader::new(section.reader()).ok()? {
                instance_moved(&mut instances, instance.ok()?)?;
            }
            let _added = component.section(&instances);
        }
        id::ALIAS => {
            let mut aliases = ComponentAliasSection::new();
            let reader = ComponentAliasSectionReader::new(section.reader()).ok()?;
            moved
                .parse_component_alias_section(&mut aliases, reader)
                .ok()?;
            let _added = component.section(&aliases);
        }
        id::INSTANCE => {
            let mut instances = ComponentInstanceSection::new();
            let reader = ComponentInstanceSectionReader::new(section.reader()).ok()?;
            moved
                .parse_component_instance_section(&mut instances, reader)
                .ok()?;
            let _added = component.section(&instances);
        }
        id::EXPORT => {
            let mut exports = ComponentExportSection::new();
            let reader = ComponentExportSectionReader::new(section.reader()).ok()?;
            moved
                .parse_component_export_section(&mut exports, reader)
                .ok()?;
            let _added = component.section(&exports);
        }
        _ => {
            let _added = component.section(&section.raw());
        }
    }
    Some(())
}

/// Adds `instance` to `instances`, moved past the image: the code's own
/// instance is handed the image's too.
fn instance_moved(instances: &mut InstanceSection, instance: Instance<'_>) -> Option<()> {
    let mut moved = Moved;
    match instance {
        Instance::Instantiate {
            module_index: 0,
            args,
        } => {
            let given = args
                .iter()
                .map(|arg| {
                    (
                        arg.name,
                        ModuleArg::Instance(moved.instance_index(arg.index)),
                    )
                })
                .chain([(IMAGE, ModuleArg::Instance(0))])
                .collect::<Vec<_>>();
            let _instantiated = instances.instantiate(0, given);
        }
        other @ (Instance::Instantiate { .. } | Instance::FromExports(_)) => {
            moved.parse_instance(instances, other).ok()?;
        }
    }
    Some(())
}

/// The numbering past the image: module 0, the code, stays; every other
/// module and every core instance moves up by one.
struct Moved;

impl Reencode for Moved {
    type Error = std::convert::Infallible;
}

impl ReencodeComponent for Moved {
    fn module_index(&mut self, ty: u32) -> u32 {
        if ty == 0 { 0 } else { ty.saturating_add(1) }
    }

    fn instance_index(&mut self, ty: u32) -> u32 {
        ty.saturating_add(1)
    }
}

fn entity(ty: TypeRef) -> Option<EntityType> {
    Some(match ty {
        TypeRef::Func(index) | TypeRef::FuncExact(index) => EntityType::Function(index),
        TypeRef::Table(ty) => EntityType::Table(table(ty)?),
        TypeRef::Global(ty) => EntityType::Global(global(ty)?),
        TypeRef::Memory(_) | TypeRef::Tag(_) => return None,
    })
}

fn val_type(ty: wasmparser::ValType) -> Option<wasm_encoder::ValType> {
    wasm_encoder::ValType::try_from(ty).ok()
}

fn table(ty: wasmparser::TableType) -> Option<wasm_encoder::TableType> {
    wasm_encoder::TableType::try_from(ty).ok()
}

fn global(ty: wasmparser::GlobalType) -> Option<wasm_encoder::GlobalType> {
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

#[cfg(test)]
#[path = "parted/tests.rs"]
mod tests;
