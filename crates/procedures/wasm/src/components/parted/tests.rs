#![expect(
    unused_results,
    reason = "the encoder's builders hand themselves back to chain on"
)]

use wasm_encoder::{
    CodeSection, Component, ConstExpr, CoreTypeSection, CustomSection, DataSection, EntityType,
    ExportKind, ExportSection, Function, FunctionSection, ImportSection, InstanceSection,
    Instruction, MemorySection, MemoryType, Module, ModuleArg, ModuleSection, TypeSection,
};
use wasmparser::{Parser, Payload};

use super::Parted;

/// The procedures of `tests/guest/src/lib.rs`, built by its `build.sh`.
const GUEST: &[u8] = include_bytes!("../../../tests/guest.wasm");

/// How the main module of [`component`] is made.
#[derive(Clone, Copy)]
enum Made {
    /// As it parts: it imports a function, defines its memory, puts data
    /// in it at a constant offset and reads it with a load.
    Parting,
    /// It imports its memory instead of defining it.
    ImportingItsMemory,
    /// It defines two memories.
    WithTwoMemories,
    /// It imports nothing.
    ImportingNothing,
    /// Its data is passive, put in memory by `memory.init`.
    Passive,
    /// Its data goes in at an offset a global sets.
    AtAGlobal,
    /// It drops its data, though the data is active.
    DroppingItsData,
    /// It has no data at all.
    WithoutData,
    /// As it parts, but its memory starts larger: another app's.
    Larger,
}

const DATA: &[u8] = b"the data the code reads";

/// One page of memory.
const PAGE: MemoryType = MemoryType {
    minimum: 1,
    maximum: None,
    memory64: false,
    shared: false,
    page_size_log2: None,
};

/// A constant `i32`.
const CONSTANT: wasm_encoder::GlobalType = wasm_encoder::GlobalType {
    val_type: wasm_encoder::ValType::I32,
    mutable: false,
    shared: false,
};

/// What a main module made as `made` imports from the host.
fn imports(made: Made) -> Option<ImportSection> {
    let mut imports = ImportSection::new();
    match made {
        Made::ImportingNothing => return None,
        Made::ImportingItsMemory => {
            imports.import("host", "memory", PAGE);
        }
        Made::AtAGlobal => {
            imports.import("host", "at", EntityType::Global(CONSTANT));
        }
        Made::Parting
        | Made::Larger
        | Made::WithTwoMemories
        | Made::Passive
        | Made::DroppingItsData
        | Made::WithoutData => {}
    }
    imports.import("host", "tick", EntityType::Function(1));
    imports.import("host", "seed", EntityType::Global(CONSTANT));
    Some(imports)
}

/// The memories a main module made as `made` defines.
fn memories(made: Made) -> MemorySection {
    let mut memories = MemorySection::new();
    let defined = match made {
        Made::ImportingItsMemory => 0,
        Made::WithTwoMemories => 2,
        Made::Parting
        | Made::Larger
        | Made::ImportingNothing
        | Made::Passive
        | Made::AtAGlobal
        | Made::DroppingItsData
        | Made::WithoutData => 1,
    };
    let ty = match made {
        Made::Larger => MemoryType { minimum: 2, ..PAGE },
        Made::Parting
        | Made::ImportingItsMemory
        | Made::WithTwoMemories
        | Made::ImportingNothing
        | Made::Passive
        | Made::AtAGlobal
        | Made::DroppingItsData
        | Made::WithoutData => PAGE,
    };
    for _ in 0..defined {
        memories.memory(ty);
    }
    memories
}

/// The code of `read`, which loads the word at 16, in a main module made
/// as `made`.
fn read(made: Made) -> CodeSection {
    let mut body = Function::new([]);
    match made {
        Made::Passive => {
            body.instruction(&Instruction::I32Const(16))
                .instruction(&Instruction::I32Const(0))
                .instruction(&Instruction::I32Const(4))
                .instruction(&Instruction::MemoryInit {
                    mem: 0,
                    data_index: 0,
                });
        }
        Made::DroppingItsData => {
            body.instruction(&Instruction::DataDrop(0));
        }
        Made::Parting
        | Made::Larger
        | Made::ImportingItsMemory
        | Made::WithTwoMemories
        | Made::ImportingNothing
        | Made::AtAGlobal
        | Made::WithoutData => {}
    }
    body.instruction(&Instruction::I32Const(16))
        .instruction(&Instruction::I32Load(wasm_encoder::MemArg {
            offset: 0,
            align: 2,
            target: wasm_encoder::MemArgTarget::Memory(0),
            ordering: None,
        }))
        .instruction(&Instruction::End);
    let mut code = CodeSection::new();
    code.function(&body);
    code
}

/// The data of a main module made as `made`.
fn data(made: Made) -> Option<DataSection> {
    let mut data = DataSection::new();
    match made {
        Made::WithoutData => return None,
        Made::Passive => {
            data.passive(DATA.iter().copied());
        }
        Made::AtAGlobal => {
            data.active(0, &ConstExpr::global_get(1), DATA.iter().copied());
        }
        Made::Parting
        | Made::Larger
        | Made::ImportingItsMemory
        | Made::WithTwoMemories
        | Made::ImportingNothing
        | Made::DroppingItsData => {
            data.active(0, &ConstExpr::i32_const(16), DATA.iter().copied());
        }
    }
    Some(data)
}

/// A main module made as `made`: it exports `memory`, and `read`.
fn main(made: Made) -> Module {
    let mut types = TypeSection::new();
    types.ty().function([], [wasm_encoder::ValType::I32]);
    types.ty().function([], []);
    let mut functions = FunctionSection::new();
    functions.function(0);
    let imports = imports(made);
    let mut tables = wasm_encoder::TableSection::new();
    tables.table(wasm_encoder::TableType {
        element_type: wasm_encoder::RefType::FUNCREF,
        table64: false,
        minimum: 1,
        maximum: None,
        shared: false,
    });
    let mut globals = wasm_encoder::GlobalSection::new();
    globals.global(CONSTANT, &ConstExpr::i32_const(7));
    let imported = u32::from(imports.is_some());
    let mut exports = ExportSection::new();
    exports.export("memory", ExportKind::Memory, 0);
    exports.export("read", ExportKind::Func, imported);
    exports.export("table", ExportKind::Table, 0);
    exports.export("seven", ExportKind::Global, imported);
    if imports.is_some() {
        exports.export("tick", ExportKind::Func, 0);
        exports.export("seed", ExportKind::Global, 0);
    }
    let mut module = Module::new();
    module.section(&types);
    if let Some(imports) = &imports {
        module.section(imports);
    }
    module
        .section(&functions)
        .section(&tables)
        .section(&memories(made))
        .section(&globals)
        .section(&exports);
    if !matches!(made, Made::WithoutData) {
        module.section(&wasm_encoder::DataCountSection { count: 1 });
    }
    module.section(&read(made));
    if let Some(data) = data(made) {
        module.section(&data);
    }
    module.section(&CustomSection {
        name: "name".into(),
        data: b"differs from app to app".into(),
    });
    module
}

/// The host's module: it defines what a main module may import.
fn host() -> Module {
    let mut types = TypeSection::new();
    types.ty().function([], []);
    let mut functions = FunctionSection::new();
    functions.function(0);
    let mut memories = MemorySection::new();
    memories.memory(PAGE);
    let mut globals = wasm_encoder::GlobalSection::new();
    globals.global(CONSTANT, &ConstExpr::i32_const(16));
    let mut exports = ExportSection::new();
    exports.export("tick", ExportKind::Func, 0);
    exports.export("memory", ExportKind::Memory, 0);
    exports.export("at", ExportKind::Global, 0);
    exports.export("seed", ExportKind::Global, 0);
    let mut code = CodeSection::new();
    let mut body = Function::new([]);
    body.instruction(&Instruction::End);
    code.function(&body);
    let mut module = Module::new();
    module
        .section(&types)
        .section(&functions)
        .section(&memories)
        .section(&globals)
        .section(&exports)
        .section(&code);
    module
}

/// A component whose main module is made as `made`, the first module,
/// instantiated after the host's.
fn component(made: Made) -> Vec<u8> {
    let mut component = Component::new();
    component.section(&ModuleSection(&main(made)));
    component.section(&ModuleSection(&host()));
    let mut instances = InstanceSection::new();
    instances.instantiate(1, std::iter::empty::<(&str, ModuleArg)>());
    instances.instantiate(0, [("host", ModuleArg::Instance(0))]);
    component.section(&instances);
    component.finish()
}

fn engine() -> wasmtime::Engine {
    wasmtime::Engine::new(&crate::limits::Limits::default().config()).unwrap()
}

/// The core modules `component` holds.
fn modules(component: &[u8]) -> Vec<Vec<u8>> {
    Parser::new(0)
        .parse_all(component)
        .filter_map(|payload| {
            if let Payload::ModuleSection {
                unchecked_range, ..
            } = payload.unwrap()
            {
                let start = usize::try_from(unchecked_range.start).unwrap();
                let end = usize::try_from(unchecked_range.end).unwrap();
                Some(component[start..end].to_vec())
            } else {
                None
            }
        })
        .collect()
}

/// Whether `module` holds `wanted` in a data segment.
fn holds_data(module: &[u8]) -> bool {
    Parser::new(0).parse_all(module).any(|payload| {
        if let Payload::DataSection(data) = payload.unwrap() {
            data.into_iter()
                .any(|segment| segment.unwrap().data == DATA)
        } else {
            false
        }
    })
}

#[test]
fn a_main_module_that_defines_its_memory_and_puts_its_data_at_constants_parts() {
    let whole = component(Made::Parting);
    let parted = Parted::of(&whole).expect("parts");
    let engine = engine();
    assert!(
        wasmtime::Module::new(&engine, parted.code()).is_ok(),
        "the code compiles"
    );
    assert!(!holds_data(parted.code()), "without its data");
    assert!(
        wasmtime::component::Component::new(&engine, parted.component()).is_ok(),
        "the component compiles"
    );
    let held = modules(parted.component());
    assert_eq!(held.len(), 2, "the image and the host's: {}", held.len());
    assert!(holds_data(&held[0]), "the image holds the data");
    assert!(!holds_data(&held[1]), "the host's is as it was");
    assert!(
        parted.name().starts_with("oleaph-code-h"),
        "{}",
        parted.name()
    );
}

/// What the component instances of `component` are handed, by index.
fn handed(component: &[u8]) -> Vec<u32> {
    let mut handed = Vec::new();
    for payload in Parser::new(0).parse_all(component) {
        let Payload::ComponentInstanceSection(read) = payload.unwrap() else {
            continue;
        };
        for instance in read {
            if let wasmparser::ComponentInstance::Instantiate { args, .. } = instance.unwrap() {
                handed.extend(args.iter().map(|arg| arg.index));
            }
        }
    }
    handed
}

#[test]
fn what_a_component_exports_past_the_main_module_moves_with_it() {
    let mut built = Component::new();
    built.section(&ModuleSection(&main(Made::Parting)));
    built.section(&ModuleSection(&host()));
    let mut instances = InstanceSection::new();
    instances.instantiate(1, std::iter::empty::<(&str, ModuleArg)>());
    instances.instantiate(0, [("host", ModuleArg::Instance(0))]);
    built.section(&instances);
    built.section(&wasm_encoder::NestedComponentSection(&Component::new()));
    let mut given = wasm_encoder::ComponentInstanceSection::new();
    given.instantiate(0, [("host", wasm_encoder::ComponentExportKind::Module, 1)]);
    built.section(&given);
    let mut exports = wasm_encoder::ComponentExportSection::new();
    exports.export("host", wasm_encoder::ComponentExportKind::Module, 1, None);
    built.section(&exports);
    let parted = Parted::of(&built.finish()).unwrap();
    let handed = handed(parted.component());
    assert_eq!(handed, [2], "the host's module, handed past the image");
    let exported: Vec<_> = Parser::new(0)
        .parse_all(parted.component())
        .filter_map(|payload| {
            if let Payload::ComponentExportSection(read) = payload.unwrap() {
                Some(read.into_iter().map(|export| export.unwrap().index))
            } else {
                None
            }
        })
        .flatten()
        .collect();
    assert_eq!(exported, [2], "the host's module, past the image");
}

#[test]
fn a_component_that_hands_its_main_module_on_does_not_part() {
    use wasm_encoder::ComponentExportKind::Module as OfModule;
    let mut given = wasm_encoder::ComponentInstanceSection::new();
    given.instantiate(0, [("main", OfModule, 0)]);
    let mut gathered = wasm_encoder::ComponentInstanceSection::new();
    gathered.export_items([("main", OfModule, 0)]);
    let mut exported = wasm_encoder::ComponentExportSection::new();
    exported.export("main", OfModule, 0, None);
    assert!(parts_with(&wasm_encoder::ComponentExportSection::new()));
    assert!(!parts_with(&given));
    assert!(!parts_with(&gathered));
    assert!(!parts_with(&exported));
}

/// Whether a component that parts but for `section` does with it at its end.
fn parts_with(section: &impl wasm_encoder::ComponentSection) -> bool {
    let mut built = Component::new();
    built.section(&ModuleSection(&main(Made::Parting)));
    built.section(&wasm_encoder::NestedComponentSection(&Component::new()));
    built.section(section);
    Parted::of(&built.finish()).is_some()
}

#[test]
fn the_same_code_with_other_data_or_names_is_named_alike() {
    let one = Parted::of(&component(Made::Parting)).unwrap();
    let mut other = main(Made::Parting);
    other.section(&CustomSection {
        name: "producers".into(),
        data: b"another app".into(),
    });
    let mut built = Component::new();
    built.section(&ModuleSection(&other));
    built.section(&ModuleSection(&host()));
    let mut instances = InstanceSection::new();
    instances.instantiate(1, std::iter::empty::<(&str, ModuleArg)>());
    instances.instantiate(0, [("host", ModuleArg::Instance(0))]);
    built.section(&instances);
    let two = Parted::of(&built.finish()).unwrap();
    assert_eq!(one.name(), two.name(), "the same code");
    assert_eq!(one.code(), two.code(), "byte for byte");
    let parted = Parted::of(&component(Made::Parting)).unwrap();
    assert_eq!(parted.component(), one.component(), "and parted alike");
}

#[test]
fn a_main_module_that_does_not_hold_its_memory_and_data_alone_stays_whole() {
    for made in [
        Made::ImportingItsMemory,
        Made::WithTwoMemories,
        Made::ImportingNothing,
        Made::Passive,
        Made::AtAGlobal,
        Made::DroppingItsData,
        Made::WithoutData,
    ] {
        let whole = component(made);
        // Any engine, the pooling one taking a single memory.
        if let Err(error) =
            wasmtime::component::Component::new(&wasmtime::Engine::default(), &whole)
        {
            panic!("a component as it was: {error:?}");
        }
        assert!(Parted::of(&whole).is_none(), "it stays whole");
    }
}

/// A component of `section`, then `main`.
fn ahead(section: &impl wasm_encoder::ComponentSection, main: &Module) -> Vec<u8> {
    let mut component = Component::new();
    component.section(section);
    component.section(&ModuleSection(main));
    component.finish()
}

#[test]
fn a_component_numbering_modules_or_core_types_ahead_of_the_main_module_stays_whole() {
    let main = main(Made::Parting);
    let mut types = CoreTypeSection::new();
    types.ty().module(&wasm_encoder::ModuleType::new());
    assert!(
        Parted::of(&ahead(&types, &main)).is_none(),
        "a core type ahead"
    );
    assert!(
        Parted::of(&ahead(&ModuleSection(&host()), &main)).is_none(),
        "a module ahead"
    );
    let mut imports = wasm_encoder::ComponentImportSection::new();
    imports.import("a-module", wasm_encoder::ComponentTypeRef::Module(0));
    let mut imported = Component::new();
    imported
        .section(&types)
        .section(&imports)
        .section(&ModuleSection(&main));
    assert!(
        Parted::of(&imported.finish()).is_none(),
        "a module imported ahead"
    );
    let mut after = Component::new();
    after.section(&ModuleSection(&main)).section(&types);
    assert!(Parted::of(&after.finish()).is_none(), "a core type after");
    let mut imported_after = Component::new();
    imported_after
        .section(&ModuleSection(&main))
        .section(&types)
        .section(&imports);
    assert!(
        Parted::of(&imported_after.finish()).is_none(),
        "a module imported after"
    );
    let mut resource = wasm_encoder::ComponentImportSection::new();
    resource.import(
        "a-resource",
        wasm_encoder::ComponentTypeRef::Type(wasm_encoder::TypeBounds::SubResource),
    );
    let mut other_after = Component::new();
    other_after
        .section(&ModuleSection(&main))
        .section(&resource);
    assert!(
        Parted::of(&other_after.finish()).is_some(),
        "but a type may be imported after"
    );
    assert!(Parted::of(b"not wasm").is_none(), "not a component");
    assert!(
        Parted::of(&Component::new().finish()).is_none(),
        "no module"
    );
}

/// An alias section of `alias` alone.
fn aliasing(alias: wasm_encoder::Alias<'_>) -> wasm_encoder::ComponentAliasSection {
    let mut aliases = wasm_encoder::ComponentAliasSection::new();
    aliases.alias(alias);
    aliases
}

#[test]
fn a_component_aliasing_a_module_stays_whole() {
    let main = main(Made::Parting);
    let exported = |kind| wasm_encoder::Alias::InstanceExport {
        instance: 0,
        kind,
        name: "it",
    };
    assert!(
        Parted::of(&ahead(
            &aliasing(exported(wasm_encoder::ComponentExportKind::Module)),
            &main
        ))
        .is_none(),
        "a module aliased ahead"
    );
    assert!(
        Parted::of(&ahead(
            &aliasing(exported(wasm_encoder::ComponentExportKind::Type)),
            &main
        ))
        .is_some(),
        "a type aliased ahead numbers no module"
    );
    let core = wasm_encoder::Alias::CoreInstanceExport {
        instance: 0,
        kind: ExportKind::Func,
        name: "it",
    };
    assert!(
        Parted::of(&ahead(&aliasing(core), &main)).is_some(),
        "nor does a core function"
    );
    let outer = wasm_encoder::Alias::Outer {
        kind: wasm_encoder::ComponentOuterAliasKind::CoreModule,
        count: 1,
        index: 0,
    };
    assert!(
        Parted::of(&ahead(&aliasing(outer), &main)).is_none(),
        "a module aliased from outside, ahead"
    );
    let mut inner = Component::new();
    inner.section(&aliasing(outer));
    let mut nested = Component::new();
    nested
        .section(&ModuleSection(&main))
        .section(&wasm_encoder::NestedComponentSection(&inner));
    assert!(
        Parted::of(&nested.finish()).is_none(),
        "a component that reaches out to a module"
    );
    let mut bare = Component::new();
    bare.section(&ModuleSection(&main))
        .section(&wasm_encoder::NestedComponentSection(&Component::new()));
    assert!(
        Parted::of(&bare.finish()).is_some(),
        "a component that reaches out to none"
    );
}

#[test]
fn the_guest_parts() {
    let parted = Parted::of(GUEST).expect("parts");
    let engine = engine();
    assert!(wasmtime::Module::new(&engine, parted.code()).is_ok());
    assert!(wasmtime::component::Component::new(&engine, parted.component()).is_ok());
}

#[test]
fn the_same_code_with_more_memory_to_start_with_is_named_alike() {
    let one = Parted::of(&component(Made::Parting)).unwrap();
    let larger = Parted::of(&component(Made::Larger)).unwrap();
    assert_eq!(one.name(), larger.name(), "the same code");
    assert_eq!(one.code(), larger.code(), "byte for byte");
    assert_ne!(one.component(), larger.component(), "each its own image");
}
