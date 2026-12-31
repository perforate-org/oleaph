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
//! Apps in Go have no engine: each is one program, the standard library
//! linked into it. The SDK links them so that the functions they share come
//! first, the same in all, and says in the custom section [`SHARED`] how many
//! there are. Of such a main module the code is those functions alone, and
//! the *app* module holds the others ([`based`]).
//!
//! A component parts only when nothing it holds could see the change of
//! where its modules and instances are numbered: otherwise it is compiled
//! whole, as before.

use wasm_encoder::{
    Component, ComponentImportSection, ComponentTypeRef, CoreTypeSection, InstanceSection, Module,
    ModuleArg, ModuleSection, ModuleType,
};
use wasmparser::{
    BinaryReader, ComponentAlias, ComponentAliasSectionReader, ComponentExportSectionReader,
    ComponentExternalKind, ComponentInstance, ComponentInstanceSectionReader,
    ComponentOuterAliasKind, Parser, Payload,
};

use super::sections::{Section, id, named, sections};
use based::Based;
use main::Main;
use moved::Moved;

mod based;
mod main;
mod moved;

/// What the code imports its memory as, and what the component hands it
/// in: the image's instance.
const IMAGE: &str = "oleaph-image";
const MEMORY: &str = "memory";

/// The custom section of a component that says how many functions of its main
/// module, the first that it defines, are the same in other components.
const SHARED: &str = "oleaph:shared";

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
            .position(|section| section.id() == id::CORE_MODULE)?;
        let (before, after) = sections.split_at(at);
        let (main, after) = after.split_first()?;
        if !before.iter().all(numbers_no_module) || !after.iter().all(sees_shift_alike) {
            return None;
        }
        let main = Main::read(main.bytes())?;
        let parts = shared(&sections)
            .and_then(|shared| Parts::based(&main, shared, after))
            .or_else(|| Parts::whole(&main))?;
        let name = format!("oleaph-code-h{}", blake3::hash(&parts.code).to_hex());
        let component = parts.component(before, after, &name)?;
        Some(Self {
            code: parts.code,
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

/// Whether `section` adds no core module or core type ahead of the main
/// module, which would number it past 0. With no core type, it imports no
/// module either, a module's type being one.
fn numbers_no_module(section: &Section<'_>) -> bool {
    match section.id() {
        id::CORE_MODULE | id::CORE_TYPE | id::COMPONENT => false,
        id::ALIAS => aliases_no_module(section.reader()),
        _ => true,
    }
}

/// Whether `section` is past the main module and either renumbered here or
/// numbers nothing that moves: no core type, and no component that reaches
/// out to a core module. With no core type, it imports no module either, a
/// module's type being one. Nor may it hand the main module itself to others,
/// who would get one that takes its memory from the image.
fn sees_shift_alike(section: &Section<'_>) -> bool {
    match section.id() {
        id::CORE_TYPE => false,
        id::COMPONENT => reaches_no_module(section.bytes()),
        id::INSTANCE => gives_no_main(section.reader()),
        id::EXPORT => exports_no_main(section.reader()),
        _ => true,
    }
}

/// Whether what the component names as `kind` and `index` is its main module.
fn is_main(kind: ComponentExternalKind, index: u32) -> bool {
    kind == ComponentExternalKind::Module && index == 0
}

/// Whether the instances `reader` reads are given nothing that is the main
/// module.
fn gives_no_main(reader: BinaryReader<'_>) -> bool {
    ComponentInstanceSectionReader::new(reader).is_ok_and(|instances| {
        instances.into_iter().all(|instance| {
            instance.is_ok_and(|instance| match instance {
                ComponentInstance::Instantiate { args, .. } => {
                    !args.iter().any(|arg| is_main(arg.kind, arg.index))
                }
                ComponentInstance::FromExports(exports) => !exports
                    .iter()
                    .any(|export| is_main(export.kind, export.index)),
            })
        })
    })
}

/// Whether none of the exports `reader` reads is the main module.
fn exports_no_main(reader: BinaryReader<'_>) -> bool {
    ComponentExportSectionReader::new(reader).is_ok_and(|exports| {
        exports
            .into_iter()
            .all(|export| export.is_ok_and(|export| !is_main(export.kind, export.index)))
    })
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

/// How many functions of its main module the component of `sections` says that
/// it shares.
fn shared(sections: &[Section<'_>]) -> Option<u32> {
    BinaryReader::new(named(sections, SHARED)?, 0)
        .read_var_u32()
        .ok()
}

/// What a main module parts into.
struct Parts {
    /// What the component imports, and its type.
    code: Vec<u8>,
    ty: ModuleType,
    /// What defines the memory, with the data in it.
    image: Module,
    /// The functions that are the app's alone, if the code is only those that it
    /// shares.
    app: Option<Module>,
    moved: Moved,
}

impl Parts {
    /// `main`, all its functions in the code.
    fn whole(main: &Main<'_>) -> Option<Self> {
        Some(Self {
            code: main.code()?,
            ty: main.ty()?,
            image: main.image(),
            app: None,
            moved: Moved::past_the_image(),
        })
    }

    /// `main`, its first `shared` functions in the code and the others in a
    /// module of their own. The sections `after` it are the component's.
    fn based(main: &Main<'_>, shared: u32, after: &[Section<'_>]) -> Option<Self> {
        let moved = Moved::past_the_base(after)?;
        let (code, ty, app) = Based::of(main, shared)?.into_parts();
        Some(Self {
            code,
            ty,
            image: main.image(),
            app: Some(app),
            moved,
        })
    }

    /// The component, the sections `before` and `after` the main module
    /// around the code imported as `name` and the other parts.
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
        types.ty().module(&self.ty);
        let mut imports = ComponentImportSection::new();
        let _imported = imports.import(name, ComponentTypeRef::Module(0));
        // The image is module 1 and instance 0, and the app module 2: what
        // comes after them moves up.
        let _typed = component
            .section(&types)
            .section(&imports)
            .section(&ModuleSection(&self.image));
        if let Some(app) = &self.app {
            let _with_app = component.section(&ModuleSection(app));
        }
        let mut instances = InstanceSection::new();
        let _instantiated = instances.instantiate(1, std::iter::empty::<(&str, ModuleArg)>());
        let _imaged = component.section(&instances);
        for &section in after {
            self.moved.section(&mut component, section)?;
        }
        Some(component.finish())
    }
}

#[cfg(test)]
#[path = "parted/tests.rs"]
mod tests;
