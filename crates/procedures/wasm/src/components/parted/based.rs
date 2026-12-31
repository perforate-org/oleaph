//! A main module whose first functions other apps have too, parted into those
//! and its own.
//!
//! The *base* holds the shared functions, and is byte for byte the same in all
//! apps that share them. So nothing in it says what else an app has:
//!
//! - it numbers only the types and the host's functions that it uses, in the
//!   order in which it does;
//! - where a shared function calls one of the app's, it calls what is in one of
//!   the first slots of the table, and the app puts it there;
//! - its table has room for the functions of any app ([`TABLE_ROOM`]), and its
//!   globals begin at zero, for the app to set.
//!
//! The *app* holds the rest, and imports from the base what it uses of it. All
//! that is said of the shared functions may be wrong, or a lie: then no other app
//! has the same base, and this one runs as it would have all the same.

use std::borrow::Cow;

use indexmap::IndexSet;
use wasm_encoder::reencode::{self, Reencode, RoundtripReencoder};
use wasm_encoder::{
    CodeSection, ConstExpr, ElementSection, Elements, EntityType, ExportKind, ExportSection,
    Function, FunctionSection, GlobalSection, ImportSection, Instruction, Module, ModuleType,
    StartSection, TableSection, TableType, TypeSection, ValType,
};
use wasmparser::{
    CodeSectionReader, ElementItems, ElementKind, ElementSectionReader, ExportSectionReader,
    FunctionBody, GlobalSectionReader, Operator, RefType, TableInit, TableSectionReader,
};

use super::super::depth;
use super::main::{Main, core};
use super::{IMAGE, MEMORY};
use crate::limits::TABLE_ROOM;

/// What the app imports the base as.
pub(super) const BASE: &str = "oleaph-base";
/// What the base exports its table as. It exports each function and global by a
/// letter and its number.
const TABLE: &str = "table";
/// The first slot of the table that is for the app's functions which shared ones
/// call.
const FIRST_SLOT: u32 = 1;

/// A main module parted.
pub(super) struct Based {
    /// The functions that other apps have too.
    base: Vec<u8>,
    /// The type of the base, as far as the app uses it.
    ty: ModuleType,
    /// The others.
    app: Module,
}

impl Based {
    /// `main`, whose first `shared` functions other apps have too, if it parts
    /// so.
    pub(super) fn of(main: &Main<'_>, shared: u32) -> Option<Self> {
        let parting = Parting::read(main, shared)?;
        let mut base = Base::new(&parting);
        let code = base.code()?;
        Some(Self {
            ty: base.ty()?,
            base: base.module(&code)?,
            app: App(&parting).module()?,
        })
    }

    /// The base, its type and the app.
    pub(super) fn into_parts(self) -> (Vec<u8>, ModuleType, Module) {
        (self.base, self.ty, self.app)
    }
}

/// A main module, read as far as this parts it.
struct Parting<'m, 'a> {
    main: &'m Main<'a>,
    /// How many functions it has from the host, which come first.
    hosts: u32,
    /// How many of its own, the first, are the base's.
    shared: u32,
    /// Its own functions: those of the base, and the app's.
    base: Vec<FunctionBody<'a>>,
    app: Vec<FunctionBody<'a>>,
    /// Its globals: the type of each, and what it begins with.
    globals: Vec<(wasm_encoder::GlobalType, Operator<'a>)>,
    /// Where its functions are in the table: from which slot on, those of the
    /// base and then others.
    slot: u32,
    based: Vec<u32>,
    others: Vec<u32>,
    /// The host's functions that those of the base call, each once, in the order
    /// in which they first do.
    asked: IndexSet<u32>,
    /// The app's functions that those of the base call, in that order too: each is
    /// in the slot of the table that is as far past the first.
    away: IndexSet<u32>,
    /// The base's functions that the app uses, by their numbers in the base, in
    /// order.
    used: IndexSet<u32>,
}

impl<'m, 'a> Parting<'m, 'a> {
    /// `main`, if it is made of nothing that this does not part: functions, one
    /// table of them, which it fills as it begins, and globals that it changes.
    fn read(main: &'m Main<'a>, shared: u32) -> Option<Self> {
        let known = |id| {
            matches!(
                id,
                core::TYPE
                    | core::IMPORT
                    | core::FUNCTION
                    | core::TABLE
                    | core::GLOBAL
                    | core::EXPORT
                    | core::ELEMENT
                    | core::CODE
            )
        };
        let hosts = main.hosts()?;
        if !main.ids().all(known) || !has_one_table(main)? {
            return None;
        }
        let mut base = Vec::new();
        for body in CodeSectionReader::new(main.section(core::CODE)?).ok()? {
            base.push(body.ok()?);
        }
        if !base.iter().all(|body| leaves_the_table(body).is_some()) {
            return None;
        }
        // The last function ends the calls that go too deep, and is the app's: a
        // trap is told by its name.
        let split = usize::try_from(shared).ok()?;
        if split == 0 || split >= base.len() {
            return None;
        }
        let app = base.split_off(split);
        let (slot, mut based) = elements(main)?;
        let of_base = |function: &u32| function.checked_sub(hosts).is_some_and(|own| own < shared);
        let run = based
            .iter()
            .take_while(|function| of_base(function))
            .count();
        let others = based.split_off(run);
        let mut parting = Self {
            main,
            hosts,
            shared,
            base,
            app,
            globals: globals(main)?,
            slot,
            based,
            others,
            asked: IndexSet::new(),
            away: IndexSet::new(),
            used: IndexSet::new(),
        };
        parting.cross()?;
        Some(parting)
    }

    /// Finds what of each other the base and the app use, and what of the host the
    /// base does.
    fn cross(&mut self) -> Option<()> {
        for body in &self.base {
            for function in called(body)? {
                let _new = match self.whose(function) {
                    Whose::Host => self.asked.insert(function),
                    Whose::App(_) => self.away.insert(function),
                    Whose::Base(_) => false,
                };
            }
        }
        let mut by_app = self.others.clone();
        by_app.extend(self.main.shown());
        for body in &self.app {
            by_app.extend(called(body)?);
        }
        let of_base = |function| match self.whose(function) {
            Whose::Base(own) => Some(own),
            Whose::Host | Whose::App(_) => None,
        };
        self.used = by_app.into_iter().filter_map(of_base).collect();
        self.used.sort_unstable();
        Some(())
    }

    /// The slot after those of the base's functions.
    fn behind_the_base(&self) -> Option<u32> {
        self.slot.checked_add(u32::try_from(self.based.len()).ok()?)
    }

    /// The type of the `own`th function of the base.
    fn type_of_base(&self, own: u32) -> Option<u32> {
        self.main.type_of(self.hosts.checked_add(own)?)
    }

    /// What the app takes from the base: the functions that it uses, the table and
    /// the globals.
    fn handed(&self) -> Option<Vec<(String, EntityType)>> {
        let mut handed = Vec::with_capacity(self.used.len());
        for &own in &self.used {
            let ty = self.type_of_base(own)?;
            handed.push((function_name(own), EntityType::Function(ty)));
        }
        handed.push((TABLE.to_owned(), EntityType::Table(table())));
        for (number, (ty, _)) in (0..).zip(&self.globals) {
            handed.push((global_name(number), EntityType::Global(*ty)));
        }
        Some(handed)
    }

    /// Whose `function` is.
    const fn whose(&self, function: u32) -> Whose {
        match function.checked_sub(self.hosts) {
            None => Whose::Host,
            Some(own) if own < self.shared => Whose::Base(own),
            Some(own) => Whose::App(own.saturating_sub(self.shared)),
        }
    }
}

/// Whose a function is, and which of theirs.
enum Whose {
    Host,
    Base(u32),
    App(u32),
}

/// The number of `one` among `all`, which come in the order of their numbers.
fn number(all: &IndexSet<u32>, one: u32) -> u32 {
    // Everything that is asked for was found by `cross`.
    let found = all.get_index_of(&one).map(u32::try_from);
    found.and_then(Result::ok).unwrap_or(u32::MAX)
}

/// How many `all` are: as many as a module can have.
fn count(all: &IndexSet<u32>) -> u32 {
    u32::try_from(all.len()).unwrap_or(u32::MAX)
}

/// The base being written.
struct Base<'p, 'm, 'a> {
    parting: &'p Parting<'m, 'a>,
    /// The types that it uses, in the order in which it first does.
    types: IndexSet<u32>,
}

impl Reencode for Base<'_, '_, '_> {
    type Error = std::convert::Infallible;

    fn type_index(&mut self, ty: u32) -> Result<u32, reencode::Error<Self::Error>> {
        Ok(self.typed(ty))
    }

    fn function_index(&mut self, func: u32) -> Result<u32, reencode::Error<Self::Error>> {
        Ok(match self.parting.whose(func) {
            Whose::Host => number(&self.parting.asked, func),
            // One of the app's is called by its slot, never by its number.
            Whose::Base(own) | Whose::App(own) => self.own(own),
        })
    }
}

impl<'p, 'm, 'a> Base<'p, 'm, 'a> {
    fn new(parting: &'p Parting<'m, 'a>) -> Self {
        Self {
            parting,
            types: IndexSet::new(),
        }
    }

    /// Its number of the type that was `ty`.
    fn typed(&mut self, ty: u32) -> u32 {
        let _new = self.types.insert(ty);
        number(&self.types, ty)
    }

    /// The number of the `own`th of its own functions: the host's come first.
    fn own(&self, own: u32) -> u32 {
        count(&self.parting.asked).saturating_add(own)
    }

    /// Its functions.
    fn code(&mut self) -> Option<CodeSection> {
        let parting = self.parting;
        let mut code = CodeSection::new();
        for body in &parting.base {
            let mut function = self.new_function_with_parsed_locals(body).ok()?;
            for operator in body.get_operators_reader().ok()? {
                self.operator(&mut function, operator.ok()?)?;
            }
            let _coded = code.function(&function);
        }
        Some(code)
    }

    /// Adds `operator` to `function`.
    fn operator(&mut self, function: &mut Function, operator: Operator<'_>) -> Option<()> {
        let away =
            calls(&operator).filter(|called| matches!(self.parting.whose(*called), Whose::App(_)));
        let Some(away) = away else {
            let _same = function.instruction(&self.instruction(operator).ok()?);
            return Some(());
        };
        let slot = number(&self.parting.away, away).checked_add(FIRST_SLOT)?;
        let _pushed = function.instruction(&Instruction::I32Const(i32::try_from(slot).ok()?));
        let type_index = self.typed(self.parting.main.type_of(away)?);
        let _called = function.instruction(&if matches!(operator, Operator::ReturnCall { .. }) {
            Instruction::ReturnCallIndirect {
                type_index,
                table_index: 0,
            }
        } else {
            Instruction::CallIndirect {
                type_index,
                table_index: 0,
            }
        });
        Some(())
    }

    /// The module of `code`, which has numbered what it uses.
    fn module(mut self, code: &CodeSection) -> Option<Vec<u8>> {
        let parting = self.parting;
        let mut functions = FunctionSection::new();
        let mut exports = ExportSection::new();
        let _table = exports.export(TABLE, ExportKind::Table, 0);
        let mut globals = GlobalSection::new();
        for (number, (ty, _)) in (0..).zip(&parting.globals) {
            let _zeroed = globals.global(*ty, &zero(ty.val_type)?);
            let _settable = exports.export(&global_name(number), ExportKind::Global, number);
        }
        for own in 0..parting.shared {
            let _defined = functions.function(self.typed(parting.type_of_base(own)?));
            let _exported = exports.export(&function_name(own), ExportKind::Func, self.own(own));
        }
        let imports = self.imports()?;
        let mut tables = TableSection::new();
        let _defined = tables.table(table());
        let mut elements = ElementSection::new();
        let slotted = parting.based.iter();
        let slotted = slotted.map(|function| self.function_index(*function).ok());
        let _filled = elements.active(
            None,
            &offset(parting.slot)?,
            Elements::Functions(Cow::Owned(slotted.collect::<Option<Vec<_>>>()?)),
        );
        let mut types = TypeSection::new();
        for ty in &self.types {
            let (params, results) = parting.main.signature(*ty)?;
            types.ty().function(params, results);
        }
        let mut module = Module::new();
        let _added = module
            .section(&types)
            .section(&imports)
            .section(&functions)
            .section(&tables)
            .section(&globals)
            .section(&exports)
            .section(&elements)
            .section(code);
        Some(module.finish())
    }

    /// What it imports: the host's functions, and the memory.
    fn imports(&mut self) -> Option<ImportSection> {
        let parting = self.parting;
        let main = parting.main;
        let mut imports = ImportSection::new();
        for function in &parting.asked {
            let (module, name) = main.host(*function)?;
            let ty = EntityType::Function(self.typed(main.type_of(*function)?));
            let _imported = imports.import(module, name, ty);
        }
        let _imported = imports.import(IMAGE, MEMORY, main.shared_memory());
        Some(imports)
    }

    /// Its type, as the component imports it: of its functions, those that the app
    /// uses.
    fn ty(&self) -> Option<ModuleType> {
        let main = self.parting.main;
        let mut ty = main.typed()?;
        for function in &self.parting.asked {
            let (module, name) = main.host(*function)?;
            let of = EntityType::Function(main.type_of(*function)?);
            let _imported = ty.import(module, name, of);
        }
        let _imported = ty.import(IMAGE, MEMORY, EntityType::Memory(main.shared_memory()));
        for (name, of) in self.parting.handed()? {
            let _exported = ty.export(&name, of);
        }
        Some(ty)
    }
}

/// The app being written.
struct App<'p, 'm, 'a>(&'p Parting<'m, 'a>);

impl Reencode for App<'_, '_, '_> {
    type Error = std::convert::Infallible;

    fn function_index(&mut self, func: u32) -> Result<u32, reencode::Error<Self::Error>> {
        let Self(parting) = self;
        let behind = |own| parting.hosts.saturating_add(own);
        Ok(match parting.whose(func) {
            Whose::Host => func,
            Whose::Base(own) => behind(number(&parting.used, own)),
            Whose::App(own) => behind(count(&parting.used)).saturating_add(own),
        })
    }
}

impl App<'_, '_, '_> {
    fn module(&mut self) -> Option<Module> {
        let Self(parting) = *self;
        let main = parting.main;
        let mut functions = FunctionSection::new();
        let first = parting.hosts.checked_add(parting.shared)?;
        let start = first.checked_add(u32::try_from(parting.app.len()).ok()?)?;
        for function in first..start {
            let _defined = functions.function(main.type_of(function)?);
        }
        // Behind them, what sets the globals as it starts.
        let _starts = functions.function(main.nothing()?);
        let mut code = CodeSection::new();
        for body in &parting.app {
            self.parse_function_body(&mut code, body.clone()).ok()?;
        }
        let _coded = code.function(&self.starting()?);
        let mut exports = ExportSection::new();
        let shown = ExportSectionReader::new(main.section(core::EXPORT)?).ok()?;
        self.parse_export_section(&mut exports, shown).ok()?;
        let too_deep = self.function_index(start.checked_sub(1)?).ok()?;
        let mut module = Module::new();
        let _added = module
            .section(&main.raw(core::TYPE)?)
            .section(&self.imports()?)
            .section(&functions)
            .section(&exports)
            .section(&StartSection {
                function_index: self.function_index(start).ok()?,
            })
            .section(&self.elements()?)
            .section(&code)
            .section(&depth::named(too_deep));
        Some(module)
    }

    /// What it imports: all that the module did, and what it uses of the base.
    fn imports(&self) -> Option<ImportSection> {
        let Self(parting) = self;
        let main = parting.main;
        let mut imports = ImportSection::new();
        for function in 0..parting.hosts {
            let (module, name) = main.host(function)?;
            let ty = EntityType::Function(main.type_of(function)?);
            let _imported = imports.import(module, name, ty);
        }
        for (name, ty) in parting.handed()? {
            let _imported = imports.import(BASE, &name, ty);
        }
        let _imported = imports.import(IMAGE, MEMORY, main.shared_memory());
        Some(imports)
    }

    /// What it puts in the table of the base: its functions that the base calls,
    /// and those that come behind the base's.
    fn elements(&mut self) -> Option<ElementSection> {
        let Self(parting) = *self;
        if FIRST_SLOT.checked_add(count(&parting.away))? > parting.slot {
            return None;
        }
        let mut elements = ElementSection::new();
        let away = parting.away.iter().copied().collect();
        let behind = parting.others.clone();
        for (slot, mut slotted) in [(FIRST_SLOT, away), (parting.behind_the_base()?, behind)] {
            for function in &mut slotted {
                *function = self.function_index(*function).ok()?;
            }
            let slotted = Elements::Functions(Cow::Owned(slotted));
            let _filled = elements.active(None, &offset(slot)?, slotted);
        }
        Some(elements)
    }

    /// The function that it starts with: it gives each global of the base what it
    /// begins with.
    fn starting(&self) -> Option<Function> {
        let mut function = Function::new([]);
        for (number, (_, begins)) in (0..).zip(&self.0.globals) {
            let begins = RoundtripReencoder.instruction(begins.clone()).ok()?;
            let _set = function
                .instruction(&begins)
                .instruction(&Instruction::GlobalSet(number));
        }
        let _end = function.instruction(&Instruction::End);
        Some(function)
    }
}

/// The table of the base.
fn table() -> TableType {
    TableType {
        element_type: wasm_encoder::RefType::FUNCREF,
        table64: false,
        minimum: u64::from(TABLE_ROOM),
        maximum: None,
        shared: false,
    }
}

fn function_name(number: u32) -> String {
    format!("f{number}")
}

fn global_name(number: u32) -> String {
    format!("g{number}")
}

/// Whether `main` has one table, of functions, that fits in that of the base.
fn has_one_table(main: &Main<'_>) -> Option<bool> {
    let mut tables = TableSectionReader::new(main.section(core::TABLE)?)
        .ok()?
        .into_iter();
    let (table, more) = (tables.next()?.ok()?, tables.next());
    Some(
        more.is_none()
            && matches!(table.init, TableInit::RefNull)
            && table.ty.element_type == RefType::FUNCREF
            && !table.ty.table64
            && !table.ty.shared
            && table.ty.initial <= u64::from(TABLE_ROOM),
    )
}

/// From which slot of its table on `main` puts functions in it, and which, if it
/// does so once and they fit.
fn elements(main: &Main<'_>) -> Option<(u32, Vec<u32>)> {
    let mut all = ElementSectionReader::new(main.section(core::ELEMENT)?)
        .ok()?
        .into_iter();
    let (only, None) = (all.next()?.ok()?, all.next()) else {
        return None;
    };
    let ElementKind::Active {
        table_index: None | Some(0),
        offset_expr,
    } = only.kind
    else {
        return None;
    };
    let Operator::I32Const { value } = constant(&offset_expr)? else {
        return None;
    };
    let ElementItems::Functions(items) = only.items else {
        return None;
    };
    let slot = u32::try_from(value).ok()?;
    let functions = items.into_iter().collect::<Result<Vec<_>, _>>().ok()?;
    let end = slot.checked_add(u32::try_from(functions.len()).ok()?)?;
    (end <= TABLE_ROOM).then_some((slot, functions))
}

/// The type of each global of `main` and what it begins with, if it changes them
/// all: the base would have to know that of one which stays.
fn globals<'a>(main: &Main<'a>) -> Option<Vec<(wasm_encoder::GlobalType, Operator<'a>)>> {
    let mut globals = Vec::new();
    for global in GlobalSectionReader::new(main.section(core::GLOBAL)?).ok()? {
        let global = global.ok()?;
        if !global.ty.mutable {
            return None;
        }
        let ty = wasm_encoder::GlobalType::try_from(global.ty).ok()?;
        globals.push((ty, constant(&global.init_expr)?));
    }
    Some(globals)
}

/// The number that `expression` is.
fn constant<'a>(expression: &wasmparser::ConstExpr<'a>) -> Option<Operator<'a>> {
    let mut operators = expression.get_operators_reader();
    let number = operators.read().ok()?;
    let ends = matches!(operators.read().ok()?, Operator::End);
    let is_number = matches!(
        number,
        Operator::I32Const { .. }
            | Operator::I64Const { .. }
            | Operator::F32Const { .. }
            | Operator::F64Const { .. }
    );
    (ends && is_number).then_some(number)
}

/// Zero, as a global of `ty` begins.
fn zero(ty: ValType) -> Option<ConstExpr> {
    match ty {
        ValType::I32 => Some(ConstExpr::i32_const(0)),
        ValType::I64 => Some(ConstExpr::i64_const(0)),
        ValType::F32 => Some(ConstExpr::f32_const(wasm_encoder::Ieee32::new(0))),
        ValType::F64 => Some(ConstExpr::f64_const(wasm_encoder::Ieee64::new(0))),
        ValType::V128 | ValType::Ref(_) => None,
    }
}

/// The offset of what begins at `slot`.
fn offset(slot: u32) -> Option<ConstExpr> {
    i32::try_from(slot).ok().map(ConstExpr::i32_const)
}

/// The function that `operator` calls by its number.
const fn calls(operator: &Operator<'_>) -> Option<u32> {
    if let Operator::Call { function_index } | Operator::ReturnCall { function_index } = operator {
        Some(*function_index)
    } else {
        None
    }
}

/// The functions that `body` calls by their numbers.
fn called(body: &FunctionBody<'_>) -> Option<Vec<u32>> {
    let mut called = Vec::new();
    for operator in body.get_operators_reader().ok()? {
        called.extend(calls(&operator.ok()?));
    }
    Some(called)
}

/// `Some` if `body` does nothing that would tell the table of the base from the
/// module's own, and takes no reference to a function.
fn leaves_the_table(body: &FunctionBody<'_>) -> Option<()> {
    for operator in body.get_operators_reader().ok()? {
        if matches!(
            operator.ok()?,
            Operator::TableSize { .. }
                | Operator::TableGrow { .. }
                | Operator::TableInit { .. }
                | Operator::ElemDrop { .. }
                | Operator::RefFunc { .. }
        ) {
            return None;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests;
