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
use std::collections::{BTreeMap, HashMap};

use wasm_encoder::reencode::{self, Reencode, RoundtripReencoder};
use wasm_encoder::{
    CodeSection, ConstExpr, ElementSection, Elements, EntityType, ExportKind, ExportSection,
    Function, FunctionSection, GlobalSection, ImportSection, Instruction, Module, ModuleType,
    StartSection, TableSection, TableType, TypeSection,
};
use wasmparser::{
    CodeSectionReader, ElementItems, ElementKind, ElementSectionReader, FuncType, FunctionBody,
    GlobalSectionReader, Operator, RefType, TableInit, TableSectionReader, TypeRef, ValType,
};

use super::super::depth;
use super::main::{Main, core, global, val_type};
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
        let mut base = Base::new(&parting)?;
        let code = base.code()?;
        let mut app = App::new(&parting)?;
        let own = app.module(&base.away)?;
        Some(Self {
            ty: base.ty(&app.used)?,
            base: base.module(&code)?,
            app: own,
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
    /// What each global begins with.
    begins: Vec<Operator<'a>>,
    /// Where its functions are in the table: from which slot on, those of the
    /// base and then others.
    slot: u32,
    based: Vec<u32>,
    others: Vec<u32>,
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
        let functions = |import: &wasmparser::Import<'_>| matches!(import.ty, TypeRef::Func(_));
        let parts = main.ids().all(known)
            && main.imported().iter().all(functions)
            && main.types().iter().all(is_plain);
        if !parts || !has_one_table(main)? {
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
        let hosts = u32::try_from(main.imported().len()).ok()?;
        let (slot, mut based) = elements(main)?;
        let of_base = |function: &u32| function.checked_sub(hosts).is_some_and(|own| own < shared);
        let run = based
            .iter()
            .take_while(|function| of_base(function))
            .count();
        let others = based.split_off(run);
        Some(Self {
            main,
            hosts,
            shared,
            base,
            app,
            begins: begins(main)?,
            slot,
            based,
            others,
        })
    }

    /// The slot after those of the base's functions.
    fn behind_the_base(&self) -> Option<u32> {
        self.slot.checked_add(u32::try_from(self.based.len()).ok()?)
    }

    /// The type of `function`.
    fn ty(&self, function: u32) -> Option<u32> {
        if let Some(own) = function.checked_sub(self.hosts) {
            return get(self.main.functions(), own);
        }
        let import = get(self.main.imported(), function)?;
        let TypeRef::Func(ty) = import.ty else {
            return None;
        };
        Some(ty)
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

/// What is numbered in the order in which it is first used.
#[derive(Default)]
struct Numbered {
    was: Vec<u32>,
    is: HashMap<u32, u32>,
}

impl Numbered {
    /// The number of what was `was`.
    fn of(&mut self, was: u32) -> u32 {
        // As many as a module can have.
        let next = u32::try_from(self.was.len()).unwrap_or(u32::MAX);
        let is = *self.is.entry(was).or_insert(next);
        if is == next {
            self.was.push(was);
        }
        is
    }
}

/// The base being written.
struct Base<'p, 'm, 'a> {
    parting: &'p Parting<'m, 'a>,
    types: Numbered,
    /// The host's functions that it calls.
    hosts: Numbered,
    /// The app's functions that it calls, by the slot that each is in.
    away: Numbered,
}

impl Reencode for Base<'_, '_, '_> {
    type Error = std::convert::Infallible;

    fn type_index(&mut self, ty: u32) -> Result<u32, reencode::Error<Self::Error>> {
        Ok(self.types.of(ty))
    }

    fn function_index(&mut self, func: u32) -> Result<u32, reencode::Error<Self::Error>> {
        Ok(match self.parting.whose(func) {
            Whose::Host => self.hosts.of(func),
            // One of the app's is called by its slot, never by its number.
            Whose::Base(own) | Whose::App(own) => self.own(own),
        })
    }
}

impl<'p, 'm, 'a> Base<'p, 'm, 'a> {
    /// That of `parting`, the host's functions that it calls numbered: they come
    /// ahead of its own.
    fn new(parting: &'p Parting<'m, 'a>) -> Option<Self> {
        let mut base = Self {
            parting,
            types: Numbered::default(),
            hosts: Numbered::default(),
            away: Numbered::default(),
        };
        for body in &parting.base {
            let mut called = called(body)?;
            called.retain(|function| matches!(parting.whose(*function), Whose::Host));
            for function in called {
                let _number = base.hosts.of(function);
            }
        }
        Some(base)
    }

    /// The number of the `own`th of its own functions.
    fn own(&self, own: u32) -> u32 {
        let hosts = u32::try_from(self.hosts.was.len()).unwrap_or(u32::MAX);
        hosts.saturating_add(own)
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
        let slot = self.away.of(away).checked_add(FIRST_SLOT)?;
        let _pushed = function.instruction(&Instruction::I32Const(i32::try_from(slot).ok()?));
        let type_index = self.types.of(self.parting.ty(away)?);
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
        for (number, ty) in (0..).zip(parting.main.globals()) {
            let _zeroed = globals.global(global(*ty)?, &zero(ty.content_type)?);
            let _settable = exports.export(&global_name(number), ExportKind::Global, number);
        }
        for own in 0..parting.shared {
            let _defined = functions.function(self.types.of(get(parting.main.functions(), own)?));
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
        for ty in &self.types.was {
            let (params, results) = signature(&get(parting.main.types(), *ty)?)?;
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
        let mut imports = ImportSection::new();
        for function in self.hosts.was.clone() {
            let import = get(self.parting.main.imported(), function)?;
            let ty = self.types.of(self.parting.ty(function)?);
            let _imported = imports.import(import.module, import.name, EntityType::Function(ty));
        }
        let memory = self.parting.main.shared_memory();
        let _imported = imports.import(IMAGE, MEMORY, memory);
        Some(imports)
    }

    /// Its type, as the component imports it: of its functions, those `used`.
    fn ty(&self, used: &BTreeMap<u32, u32>) -> Option<ModuleType> {
        let main = self.parting.main;
        let mut ty = ModuleType::new();
        for function in main.types() {
            let (params, results) = signature(function)?;
            ty.ty().function(params, results);
        }
        for &function in &self.hosts.was {
            let import = get(main.imported(), function)?;
            let of = EntityType::Function(self.parting.ty(function)?);
            let _imported = ty.import(import.module, import.name, of);
        }
        let memory = main.shared_memory();
        let _imported = ty.import(IMAGE, MEMORY, EntityType::Memory(memory));
        for (name, of) in exported(self.parting, used)? {
            let _exported = ty.export(&name, of);
        }
        Some(ty)
    }
}

/// What the app takes from the base: the functions `used`, the table and the
/// globals.
fn exported(
    parting: &Parting<'_, '_>,
    used: &BTreeMap<u32, u32>,
) -> Option<Vec<(String, EntityType)>> {
    let mut exported = Vec::with_capacity(used.len());
    for &own in used.keys() {
        let ty = get(parting.main.functions(), own)?;
        exported.push((function_name(own), EntityType::Function(ty)));
    }
    exported.push((TABLE.to_owned(), EntityType::Table(table())));
    for (number, ty) in (0..).zip(parting.main.globals()) {
        exported.push((global_name(number), EntityType::Global(global(*ty)?)));
    }
    Some(exported)
}

/// The app being written.
struct App<'p, 'm, 'a> {
    parting: &'p Parting<'m, 'a>,
    /// The functions of the base that it uses, each by its number there, and
    /// which of those used it is.
    used: BTreeMap<u32, u32>,
}

impl Reencode for App<'_, '_, '_> {
    type Error = std::convert::Infallible;

    fn function_index(&mut self, func: u32) -> Result<u32, reencode::Error<Self::Error>> {
        let ahead = self.parting.hosts;
        let used = u32::try_from(self.used.len()).unwrap_or(u32::MAX);
        Ok(match self.parting.whose(func) {
            Whose::Host => func,
            Whose::Base(own) => {
                let which = self.used.get(&own).copied().unwrap_or(u32::MAX);
                ahead.saturating_add(which)
            }
            Whose::App(own) => ahead.saturating_add(used).saturating_add(own),
        })
    }
}

impl<'p, 'm, 'a> App<'p, 'm, 'a> {
    /// That of `parting`, the functions of the base that it uses numbered.
    fn new(parting: &'p Parting<'m, 'a>) -> Option<Self> {
        let mut wanted = parting.others.clone();
        for body in &parting.app {
            wanted.extend(called(body)?);
        }
        for export in parting.main.exports() {
            if matches!(export.kind, wasmparser::ExternalKind::Func) {
                wanted.push(export.index);
            }
        }
        let mut of_base = BTreeMap::new();
        for function in wanted {
            if let Whose::Base(own) = parting.whose(function) {
                let _new = of_base.insert(own, 0);
            }
        }
        for (number, used) in (0..).zip(of_base.values_mut()) {
            *used = number;
        }
        Some(Self {
            parting,
            used: of_base,
        })
    }

    /// The module: `away` are its functions that the base calls.
    fn module(&mut self, away: &Numbered) -> Option<Module> {
        let parting = self.parting;
        let main = parting.main;
        let mut functions = FunctionSection::new();
        let split = usize::try_from(parting.shared).ok()?;
        for ty in main.functions().get(split..)? {
            let _defined = functions.function(*ty);
        }
        // Behind them, what sets the globals as it starts.
        let _defined = functions.function(nothing(main)?);
        let last = u32::try_from(main.functions().len()).ok()?;
        let last = parting.hosts.checked_add(last)?;
        let start = self.function_index(last).ok()?;
        let mut code = CodeSection::new();
        for body in &parting.app {
            self.parse_function_body(&mut code, body.clone()).ok()?;
        }
        let _coded = code.function(&self.starting()?);
        let mut exports = ExportSection::new();
        for export in main.exports() {
            self.parse_export(&mut exports, *export).ok()?;
        }
        let too_deep = self.function_index(last.checked_sub(1)?).ok()?;
        let mut module = Module::new();
        let _added = module
            .section(&main.raw(core::TYPE)?)
            .section(&self.imports()?)
            .section(&functions)
            .section(&exports)
            .section(&StartSection {
                function_index: start,
            })
            .section(&self.elements(away)?)
            .section(&code)
            .section(&depth::named(too_deep));
        Some(module)
    }

    /// What it imports: all that the module did, and what it uses of the base.
    fn imports(&self) -> Option<ImportSection> {
        let main = self.parting.main;
        let mut imports = ImportSection::new();
        for (number, import) in (0..).zip(main.imported()) {
            let ty = EntityType::Function(self.parting.ty(number)?);
            let _imported = imports.import(import.module, import.name, ty);
        }
        for (name, ty) in exported(self.parting, &self.used)? {
            let _imported = imports.import(BASE, &name, ty);
        }
        let _imported = imports.import(IMAGE, MEMORY, main.shared_memory());
        Some(imports)
    }

    /// What it puts in the table of the base: the functions `away`, and those
    /// that come behind the base's.
    fn elements(&mut self, away: &Numbered) -> Option<ElementSection> {
        let mut elements = ElementSection::new();
        let parting = self.parting;
        let slots = [
            (FIRST_SLOT, &away.was),
            (parting.behind_the_base()?, &parting.others),
        ];
        let free = u32::try_from(away.was.len()).ok()?;
        if FIRST_SLOT.checked_add(free)? > parting.slot {
            return None;
        }
        for (slot, functions) in slots {
            let mut slotted = Vec::with_capacity(functions.len());
            for function in functions {
                slotted.push(self.function_index(*function).ok()?);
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
        for (number, begins) in (0..).zip(&self.parting.begins) {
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

/// What each global of `main` begins with, if it changes them all: the base would
/// have to know that of one which stays.
fn begins<'a>(main: &Main<'a>) -> Option<Vec<Operator<'a>>> {
    let mut begins = Vec::new();
    for global in GlobalSectionReader::new(main.section(core::GLOBAL)?).ok()? {
        let global = global.ok()?;
        if !global.ty.mutable {
            return None;
        }
        begins.push(constant(&global.init_expr)?);
    }
    Some(begins)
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

/// The type of a function that takes and returns nothing, which `main` has for
/// the one that ends the calls that go too deep.
fn nothing(main: &Main<'_>) -> Option<u32> {
    let nothing = |ty: &FuncType| ty.params().is_empty() && ty.results().is_empty();
    u32::try_from(main.types().iter().position(nothing)?).ok()
}

/// Whether `ty` names no other type, which would be numbered otherwise in the
/// base.
fn is_plain(ty: &FuncType) -> bool {
    let mut types = ty.params().iter().chain(ty.results());
    types.all(|of| !matches!(of, ValType::Ref(to) if to.type_index().is_some()))
}

/// What `ty` takes and returns.
type Signature = (Vec<wasm_encoder::ValType>, Vec<wasm_encoder::ValType>);

fn signature(ty: &FuncType) -> Option<Signature> {
    let of = |types: &[ValType]| types.iter().copied().map(val_type).collect::<Option<_>>();
    Some((of(ty.params())?, of(ty.results())?))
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

/// The one of `number` in `all`.
fn get<T: Clone>(all: &[T], number: u32) -> Option<T> {
    all.get(usize::try_from(number).ok()?).cloned()
}

#[cfg(test)]
mod tests;
