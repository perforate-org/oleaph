//! What comes after the main module of a component, renumbered past the parts
//! that take its place.

use wasm_encoder::reencode::{Reencode, ReencodeComponent};
use wasm_encoder::{
    Component, ComponentAliasSection, ComponentExportSection, ComponentInstanceSection,
    InstanceSection, ModuleArg,
};
use wasmparser::{
    ComponentAliasSectionReader, ComponentExportSectionReader, ComponentInstanceSectionReader,
    Instance, InstanceSectionReader, InstantiationArg,
};

use super::super::sections::{Section, id};
use super::IMAGE;
use super::based::BASE;

/// The parts that are instantiated ahead of the main module.
#[derive(Debug, Clone, Copy)]
enum Ahead {
    /// The image, first of all.
    Image,
    /// The image, and the base just ahead of the app, which is the instance of
    /// this number in the component as it was.
    Base(u32),
}

/// The numbering past the parts. The code is module 0 and the image module 1;
/// the app, if it has its own, is module 2, in the main module's place.
#[derive(Debug, Clone, Copy)]
pub(super) struct Moved(Ahead);

impl Moved {
    /// Past the image alone.
    pub(super) const fn past_the_image() -> Self {
        Self(Ahead::Image)
    }

    /// Past the image and the base, if the sections `after` the main module
    /// instantiate it once: a base of its own for each app.
    pub(super) fn past_the_base(after: &[Section<'_>]) -> Option<Self> {
        let mut are_main = Vec::new();
        for section in after
            .iter()
            .filter(|section| section.id() == id::CORE_INSTANCE)
        {
            for instance in InstanceSectionReader::new(section.reader()).ok()? {
                are_main.push(matches!(
                    instance.ok()?,
                    Instance::Instantiate {
                        module_index: 0,
                        ..
                    }
                ));
            }
        }
        let mut mains = (0..).zip(are_main).filter(|(_, is_main)| *is_main);
        let (Some((main, _)), None) = (mains.next(), mains.next()) else {
            return None;
        };
        Some(Self(Ahead::Base(main)))
    }

    /// Adds `section`, from past the main module, to `component`, each module
    /// and instance that it names renumbered.
    pub(super) fn section(mut self, component: &mut Component, section: Section<'_>) -> Option<()> {
        match section.id() {
            id::CORE_INSTANCE => {
                let mut instances = InstanceSection::new();
                for instance in InstanceSectionReader::new(section.reader()).ok()? {
                    self.instance(&mut instances, instance.ok()?)?;
                }
                let _added = component.section(&instances);
            }
            id::ALIAS => {
                let mut aliases = ComponentAliasSection::new();
                let reader = ComponentAliasSectionReader::new(section.reader()).ok()?;
                self.parse_component_alias_section(&mut aliases, reader)
                    .ok()?;
                let _added = component.section(&aliases);
            }
            id::INSTANCE => {
                let mut instances = ComponentInstanceSection::new();
                let reader = ComponentInstanceSectionReader::new(section.reader()).ok()?;
                self.parse_component_instance_section(&mut instances, reader)
                    .ok()?;
                let _added = component.section(&instances);
            }
            id::EXPORT => {
                let mut exports = ComponentExportSection::new();
                let reader = ComponentExportSectionReader::new(section.reader()).ok()?;
                self.parse_component_export_section(&mut exports, reader)
                    .ok()?;
                let _added = component.section(&exports);
            }
            _ => {
                let _added = component.section(&section.raw());
            }
        }
        Some(())
    }

    /// Adds `instance` to `instances`, renumbered: the main module's is handed
    /// the image too, and the base's just ahead of it.
    fn instance(mut self, instances: &mut InstanceSection, instance: Instance<'_>) -> Option<()> {
        match instance {
            Instance::Instantiate {
                module_index: 0,
                args,
            } => {
                let mut given = self.given(&args);
                given.push((IMAGE, ModuleArg::Instance(0)));
                let _instantiated = instances.instantiate(0, given.iter().copied());
                if let Ahead::Base(main) = self.0 {
                    given.push((BASE, ModuleArg::Instance(main.checked_add(1)?)));
                    let _app = instances.instantiate(2, given);
                }
            }
            other @ (Instance::Instantiate { .. } | Instance::FromExports(_)) => {
                self.parse_instance(instances, other).ok()?;
            }
        }
        Some(())
    }

    /// `args`, renumbered.
    fn given<'a>(mut self, args: &[InstantiationArg<'a>]) -> Vec<(&'a str, ModuleArg)> {
        args.iter()
            .map(|arg| {
                (
                    arg.name,
                    ModuleArg::Instance(self.instance_index(arg.index)),
                )
            })
            .collect()
    }
}

impl Reencode for Moved {
    type Error = std::convert::Infallible;
}

impl ReencodeComponent for Moved {
    fn module_index(&mut self, ty: u32) -> u32 {
        match self.0 {
            // The main module is only ever instantiated, by `instance`.
            Ahead::Image => ty.saturating_add(1),
            Ahead::Base(_) => ty.saturating_add(2),
        }
    }

    fn instance_index(&mut self, ty: u32) -> u32 {
        match self.0 {
            Ahead::Base(main) if ty >= main => ty.saturating_add(2),
            Ahead::Image | Ahead::Base(_) => ty.saturating_add(1),
        }
    }
}
