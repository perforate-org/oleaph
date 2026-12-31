//! What each module of a component gets of the depth of all.

use wasm_encoder::{Component, RawSection};
use wasmparser::{
    ComponentAlias, ComponentAliasSectionReader, ComponentExternalKind,
    ComponentImportSectionReader, ComponentInstance, ComponentInstanceSectionReader,
    ComponentOuterAliasKind, ComponentTypeRef, Instance, InstanceSectionReader, Parser,
};

use super::super::sections::{Section, id, sections};
use super::Uncounted;
use super::module::Module;
use crate::limits::{CORE_IN_ONE, MOST};

/// One more part in this many of all the code is what a module weighs besides
/// its own: a shim of a few functions is given room for its calls too.
const LEAST: u64 = 64;

/// A component as what is in it: its modules, and the components within it.
pub(super) struct Tree<'a> {
    held: Vec<Held<'a>>,
    whose: Whose,
}

/// A section of a component.
enum Held<'a> {
    /// A module, and how many times it is instantiated.
    Module(Module<'a>, u64),
    /// A component, and how many times it is instantiated.
    Component(Tree<'a>, u64),
    Other(Section<'a>),
}

/// Whose modules and components one instantiates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Whose {
    /// Its own alone.
    Own,
    /// Some that it has from another, which cannot tell how often it is
    /// instantiated then.
    Others,
}

impl<'a> Tree<'a> {
    /// What is in the component `body`.
    pub(super) fn of(body: &'a [u8]) -> Result<Self, Uncounted> {
        let sections = Some(body)
            .filter(|body| Parser::is_component(body))
            .and_then(sections)
            .ok_or(Uncounted::Torn)?;
        let mut numbers = Numbers::default();
        for (at, section) in sections.iter().enumerate() {
            numbers.read(at, *section)?;
        }
        let mut whose = numbers.whose();
        let mut held = Vec::with_capacity(sections.len());
        for (at, section) in sections.into_iter().enumerate() {
            held.push(match section.id() {
                id::CORE_MODULE => {
                    Held::Module(Module::read(section.bytes())?, numbers.modules.times(at))
                }
                id::COMPONENT => {
                    let within = Self::of(section.bytes())?;
                    whose = whose.max(within.whose);
                    Held::Component(within, numbers.components.times(at))
                }
                _ => Held::Other(section),
            });
        }
        Ok(Self { held, whose })
    }

    /// The component, each of its modules counting within its share of
    /// [`MOST`].
    pub(super) fn counted(&self) -> Result<Vec<u8>, Uncounted> {
        let mut codes = Vec::new();
        self.codes(1, &mut codes);
        let all = |weight: &dyn Fn(u64) -> u64| {
            codes.iter().fold(0_u64, |all, (code, times)| {
                all.saturating_add(weight(*code).saturating_mul(*times))
            })
        };
        let shim = all(&|code| code).div_ceil(LEAST).max(1);
        let weight = |code: u64| code.saturating_add(shim);
        let whole = match self.whose {
            Whose::Own => all(&weight),
            Whose::Others => {
                let heaviest = codes.iter().map(|(code, _)| weight(*code)).max();
                heaviest
                    .unwrap_or_default()
                    .saturating_mul(u64::from(CORE_IN_ONE))
            }
        };
        self.within(&|code| {
            let share = u64::from(MOST).saturating_mul(weight(code));
            let share = share.checked_div(whole).unwrap_or_default();
            u32::try_from(share).unwrap_or(MOST).min(MOST)
        })
    }

    /// Adds to `codes` how much code each module holds, and how many times
    /// it is instantiated when the component is so `times`.
    fn codes(&self, times: u64, codes: &mut Vec<(u64, u64)>) {
        for held in &self.held {
            match held {
                Held::Module(module, each) => {
                    codes.push((module.code(), times.saturating_mul(*each)));
                }
                Held::Component(tree, each) => tree.codes(times.saturating_mul(*each), codes),
                Held::Other(_) => {}
            }
        }
    }

    /// The component, each module counting within what `share` says of the
    /// code that it holds.
    fn within(&self, share: &dyn Fn(u64) -> u32) -> Result<Vec<u8>, Uncounted> {
        let mut component = Component::new();
        for held in &self.held {
            let (id, bytes) = match held {
                Held::Module(module, _) => (id::CORE_MODULE, module.counted(share(module.code()))?),
                Held::Component(tree, _) => (id::COMPONENT, tree.within(share)?),
                Held::Other(section) => {
                    let _added = component.section(&section.raw());
                    continue;
                }
            };
            let _added = component.section(&RawSection { id, data: &bytes });
        }
        Ok(component.finish())
    }
}

/// The modules, or the components, that a component numbers.
#[derive(Default)]
struct Numbered {
    /// Where each of its own is among its sections; `None` for one that it
    /// has from elsewhere.
    at: Vec<Option<usize>>,
    /// Those that it instantiates, once for each time.
    instantiated: Vec<u32>,
}

impl Numbered {
    /// How many times it instantiates what is at `at`: once at least, as
    /// what is passed on may be instantiated elsewhere.
    fn times(&self, at: usize) -> u64 {
        let number = self.at.iter().position(|own| *own == Some(at));
        let number = number.and_then(|number| u32::try_from(number).ok());
        let instantiated = self.instantiated.iter().copied();
        let times = instantiated.filter(|of| Some(*of) == number).count();
        u64::try_from(times).unwrap_or(u64::MAX).max(1)
    }

    /// Whose are those that it instantiates.
    fn whose(&self) -> Whose {
        let own = |of: &u32| {
            let of = usize::try_from(*of).ok();
            of.and_then(|of| self.at.get(of))
                .is_some_and(Option::is_some)
        };
        if self.instantiated.iter().all(own) {
            Whose::Own
        } else {
            Whose::Others
        }
    }
}

/// What a component numbers, as its sections are read in order.
#[derive(Default)]
struct Numbers {
    modules: Numbered,
    components: Numbered,
}

impl Numbers {
    /// Whose are the modules and components that it instantiates.
    fn whose(&self) -> Whose {
        self.modules.whose().max(self.components.whose())
    }

    /// Reads what `section`, the `at`th, numbers or instantiates.
    fn read(&mut self, at: usize, section: Section<'_>) -> Result<(), Uncounted> {
        match section.id() {
            id::CORE_MODULE => self.modules.at.push(Some(at)),
            id::COMPONENT => self.components.at.push(Some(at)),
            id::CORE_INSTANCE => {
                for instance in InstanceSectionReader::new(section.reader())? {
                    self.modules.instantiated.extend(module_of(&instance?));
                }
            }
            id::INSTANCE => {
                for instance in ComponentInstanceSectionReader::new(section.reader())? {
                    let component = component_of(&instance?);
                    self.components.instantiated.extend(component);
                }
            }
            id::ALIAS => {
                for alias in ComponentAliasSectionReader::new(section.reader())? {
                    self.alias(&alias?);
                }
            }
            id::IMPORT => {
                for import in ComponentImportSectionReader::new(section.reader())? {
                    self.import(import?.ty);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Numbers what it imports as `ty`.
    fn import(&mut self, ty: ComponentTypeRef) {
        if matches!(ty, ComponentTypeRef::Module(_)) {
            self.modules.at.push(None);
        } else if matches!(ty, ComponentTypeRef::Component(_)) {
            self.components.at.push(None);
        }
    }

    /// Numbers what `alias` brings in.
    fn alias(&mut self, alias: &ComponentAlias<'_>) {
        if matches!(
            alias,
            ComponentAlias::InstanceExport {
                kind: ComponentExternalKind::Module,
                ..
            } | ComponentAlias::Outer {
                kind: ComponentOuterAliasKind::CoreModule,
                ..
            }
        ) {
            self.modules.at.push(None);
        } else if matches!(
            alias,
            ComponentAlias::InstanceExport {
                kind: ComponentExternalKind::Component,
                ..
            } | ComponentAlias::Outer {
                kind: ComponentOuterAliasKind::Component,
                ..
            }
        ) {
            self.components.at.push(None);
        }
    }
}

/// The module that `instance` is of, if it is of one.
const fn module_of(instance: &Instance<'_>) -> Option<u32> {
    match instance {
        Instance::Instantiate { module_index, .. } => Some(*module_index),
        Instance::FromExports(_) => None,
    }
}

/// The component that `instance` is of, if it is of one.
const fn component_of(instance: &ComponentInstance<'_>) -> Option<u32> {
    match instance {
        ComponentInstance::Instantiate {
            component_index, ..
        } => Some(*component_index),
        ComponentInstance::FromExports(_) => None,
    }
}
