//! A module whose functions count how deep they call each other.

use std::collections::BTreeMap;
use std::ops::Range;

use wasm_encoder::reencode::{Reencode as _, RoundtripReencoder};
use wasm_encoder::{
    BlockType, CodeSection, ConstExpr, Encode as _, FunctionSection, GlobalSection, GlobalType,
    Instruction, NameMap, NameSection, RawSection, TypeSection, ValType,
};
use wasmparser::{
    BinaryReader, CompositeInnerType, FuncToValidate, FuncValidatorAllocations, FunctionBody,
    Operator, OperatorsReader, Parser, Payload, SubType, TypeRef, TypeSectionReader, ValidPayload,
    Validator, ValidatorResources, WasmFeatures, WasmModuleResources as _,
};

use super::weight::{Tally, Weight};
use super::{TOO_DEEP, Uncounted};

/// The ids of the sections that come after a module's globals: its exports,
/// what it starts with, its elements, how much data it has, its code and its
/// data.
const AFTER_GLOBALS: [u8; 6] = [7, 8, 9, 12, 10, 11];

/// A module as it was written.
pub(super) struct Module<'a> {
    bytes: &'a [u8],
    /// The bytes of its functions.
    code: u64,
}

impl<'a> Module<'a> {
    /// The module `bytes`.
    pub(super) fn read(bytes: &'a [u8]) -> Result<Self, Uncounted> {
        let mut code = 0;
        for payload in Parser::new(0).parse_all(bytes) {
            if let Payload::CodeSectionStart { size, .. } = payload? {
                code = u64::from(size);
            }
        }
        Ok(Self { bytes, code })
    }

    /// The bytes of its functions.
    pub(super) const fn code(&self) -> u64 {
        self.code
    }

    /// The module, its functions weighing `share` slots at most together.
    pub(super) fn counted(&self, share: u32) -> Result<Vec<u8>, Uncounted> {
        if self.code == 0 {
            return Ok(self.bytes.to_vec());
        }
        let mut validator = Validator::new_with_features(WasmFeatures::all());
        let mut writing = Writing::new(share);
        for payload in Parser::new(0).parse_all(self.bytes) {
            let payload = payload?;
            if let ValidPayload::Func(function, body) = validator.payload(&payload)? {
                writing.function(function, &body)?;
            }
            writing.section(&payload, self.bytes)?;
        }
        Ok(writing.finish())
    }
}

/// A module that is being written: the one that is read, whose types,
/// functions and globals keep their numbers, with what counts behind them.
struct Writing {
    share: u32,
    module: wasm_encoder::Module,
    /// The types there are so far, and those of the blocks that hold what
    /// functions of several results do, by the type of the function.
    types: u32,
    blocks: BTreeMap<u32, u32>,
    /// The functions there are so far: the last ends the calls that go too
    /// deep.
    functions: u32,
    /// The type of that function.
    too_deep: u32,
    /// The globals there are so far: the last holds what is left.
    globals: u32,
    left: Option<u32>,
    code: CodeSection,
    /// The functions whose code is still to come.
    coming: u32,
}

impl Writing {
    fn new(share: u32) -> Self {
        Self {
            share,
            module: wasm_encoder::Module::new(),
            types: 0,
            blocks: BTreeMap::new(),
            functions: 0,
            too_deep: 0,
            globals: 0,
            left: None,
            code: CodeSection::new(),
            coming: 0,
        }
    }

    /// Writes the section that `payload` is of `module`, if it is one.
    fn section(&mut self, payload: &Payload<'_>, module: &[u8]) -> Result<(), Uncounted> {
        if let Payload::TypeSection(types) = payload {
            return self.typed(types.clone());
        }
        if let Payload::FunctionSection(functions) = payload {
            self.functions = self.functions.saturating_add(functions.count());
            let mut written = FunctionSection::new();
            RoundtripReencoder.parse_function_section(&mut written, functions.clone())?;
            let _added = self.module.section(written.function(self.too_deep));
            return Ok(());
        }
        if let Payload::GlobalSection(globals) = payload {
            self.globals = self.globals.saturating_add(globals.count());
            let mut written = GlobalSection::new();
            RoundtripReencoder.parse_global_section(&mut written, globals.clone())?;
            self.counting(written);
            return Ok(());
        }
        if let Payload::ImportSection(imports) = payload {
            for import in imports.clone().into_imports() {
                self.imported(import?.ty);
            }
        }
        let Some((id, range)) = payload.as_section() else {
            return Ok(());
        };
        if self.left.is_none() && AFTER_GLOBALS.contains(&id) {
            self.counting(GlobalSection::new());
        }
        if let Payload::CodeSectionStart { count, .. } = payload {
            self.coming = *count;
            return Ok(());
        }
        let of = |at| usize::try_from(at).map_err(|_| Uncounted::Torn);
        let data = module.get(of(range.start)?..of(range.end)?);
        let data = data.ok_or(Uncounted::Torn)?;
        let _added = self.module.section(&RawSection { id, data });
        Ok(())
    }

    /// Counts what is imported as `ty`.
    const fn imported(&mut self, ty: TypeRef) {
        if matches!(ty, TypeRef::Func(_) | TypeRef::FuncExact(_)) {
            self.functions = self.functions.saturating_add(1);
        } else if matches!(ty, TypeRef::Global(_)) {
            self.globals = self.globals.saturating_add(1);
        }
    }

    /// Writes `types`, and behind them those that counting needs.
    fn typed(&mut self, types: TypeSectionReader<'_>) -> Result<(), Uncounted> {
        let mut written = TypeSection::new();
        let mut several = Vec::new();
        for group in types.clone() {
            for ty in group?.into_types() {
                let results = results(&ty).filter(|results| !matches!(results, [] | [_]));
                several.extend(results.map(|results| (self.types, reencoded(results))));
                self.types = self.types.saturating_add(1);
            }
        }
        RoundtripReencoder.parse_type_section(&mut written, types)?;
        self.too_deep = self.types;
        written.ty().function([], []);
        for (function, results) in several {
            self.types = self.types.saturating_add(1);
            let _new = self.blocks.insert(function, self.types);
            written.ty().function([], results?);
        }
        let _added = self.module.section(&written);
        Ok(())
    }

    /// Writes `globals`, and behind them the one that holds what is left.
    fn counting(&mut self, mut globals: GlobalSection) {
        let ty = GlobalType {
            val_type: ValType::I32,
            mutable: true,
            shared: false,
        };
        let _global = globals.global(ty, &ConstExpr::i32_const(self.share.cast_signed()));
        let _added = self.module.section(&globals);
        self.left = Some(self.globals);
    }

    /// Writes the code of the next `function`, `body`: and once it is the
    /// last, that of the one that ends the calls that go too deep.
    fn function(
        &mut self,
        function: FuncToValidate<ValidatorResources>,
        body: &FunctionBody<'_>,
    ) -> Result<(), Uncounted> {
        let ty = function.resources.sub_type_at(function.ty);
        let results = reencoded(ty.and_then(results).unwrap_or_default())?;
        let results = match (self.blocks.get(&function.ty), results.first()) {
            (Some(block), _) => BlockType::FunctionType(*block),
            (None, Some(result)) => BlockType::Result(*result),
            (None, None) => BlockType::Empty,
        };
        let counter = Counter {
            left: self.left.ok_or(Uncounted::Torn)?,
            too_deep: self.functions,
            results,
        };
        let _coded = self.code.raw(&counter.counted(function, body)?);
        self.coming = self.coming.saturating_sub(1);
        if self.coming == 0 {
            let mut too_deep = wasm_encoder::Function::new([]);
            let _trap = too_deep.instruction(&Instruction::Unreachable);
            let _end = too_deep.instruction(&Instruction::End);
            let _added = self.module.section(self.code.function(&too_deep));
        }
        Ok(())
    }

    /// The module, with the name of the function that is told apart by it.
    fn finish(mut self) -> Vec<u8> {
        let mut functions = NameMap::new();
        functions.append(self.functions, TOO_DEEP);
        let mut names = NameSection::new();
        names.functions(&functions);
        let _added = self.module.section(&names);
        self.module.finish()
    }
}

/// What a function of `ty` returns, if it is a function's.
fn results(ty: &SubType) -> Option<&[wasmparser::ValType]> {
    if let CompositeInnerType::Func(function) = &ty.composite_type.inner {
        return Some(function.results());
    }
    None
}

/// `types`, to be written.
fn reencoded(types: &[wasmparser::ValType]) -> Result<Vec<ValType>, Uncounted> {
    let mut reencoded = Vec::with_capacity(types.len());
    for ty in types {
        reencoded.push(RoundtripReencoder.val_type(*ty)?);
    }
    Ok(reencoded)
}

/// What makes a function count.
struct Counter {
    /// The global that holds what is left.
    left: u32,
    /// The function that ends the calls that go too deep.
    too_deep: u32,
    /// The type of the block that takes the place of the function's own.
    results: BlockType,
}

impl Counter {
    /// The code of `function`, `body`, counting: what it was in a block,
    /// which it leaves where it returned, and its weight taken ahead of that
    /// and put back behind it.
    fn counted(
        &self,
        function: FuncToValidate<ValidatorResources>,
        body: &FunctionBody<'_>,
    ) -> Result<Vec<u8>, Uncounted> {
        let mut validator = function.into_validator(FuncValidatorAllocations::default());
        let mut reader = body.get_binary_reader();
        validator.read_locals(&mut reader)?;
        let mut operators = OperatorsReader::new(reader);
        let begins = operators.original_position();
        let was = validator.len_locals();
        let mut tally = Tally::new(&validator);
        let mut turns = Vec::new();
        let mut nested = 0_u32;
        while !operators.eof() {
            let at = operators.original_position();
            let operator = operators.read()?;
            validator.op(at, &operator)?;
            tally.read(&operator, &validator);
            if let Some(turn) = Turn::of(&operator, nested) {
                turns.push((at..operators.original_position(), turn));
            } else if begins_a_block(&operator) {
                nested = nested.saturating_add(1);
            } else if matches!(operator, Operator::End) {
                nested = nested.saturating_sub(1);
            }
        }
        let own = Copied {
            bytes: body.as_bytes(),
            from: body.range().start,
        };
        let Weight::Slots(weight) = tally.weight() else {
            return Ok(own.bytes.to_vec());
        };
        let mut code = own.with_a_local(begins)?;
        self.take(weight, was, &mut code);
        Instruction::Block(self.results).encode(&mut code);
        let mut done = begins;
        for (at, turn) in turns {
            code.extend_from_slice(own.within(done..at.start)?);
            done = at.end;
            match turn {
                Turn::Return(blocks) => Instruction::Br(blocks).encode(&mut code),
                Turn::Call => {
                    self.put_back(was, &mut code);
                    code.extend_from_slice(own.within(at)?);
                }
                Turn::End => {
                    Instruction::End.encode(&mut code);
                    self.put_back(was, &mut code);
                    Instruction::End.encode(&mut code);
                }
            }
        }
        Ok(code)
    }

    /// Takes `weight` from what is left, which it keeps in the local `was`,
    /// and ends the call if that is less.
    fn take(&self, weight: u32, was: u32, code: &mut Vec<u8>) {
        for instruction in [
            Instruction::GlobalGet(self.left),
            Instruction::LocalTee(was),
            Instruction::I32Const(weight.cast_signed()),
            Instruction::I32Sub,
            Instruction::GlobalSet(self.left),
            Instruction::GlobalGet(self.left),
            Instruction::I32Const(0),
            Instruction::I32LtS,
            Instruction::If(BlockType::Empty),
            Instruction::Call(self.too_deep),
            Instruction::End,
        ] {
            instruction.encode(code);
        }
    }

    /// Puts back what it took: what is left is what the local `was` kept.
    fn put_back(&self, was: u32, code: &mut Vec<u8>) {
        Instruction::LocalGet(was).encode(code);
        Instruction::GlobalSet(self.left).encode(code);
    }
}

/// Where a function ends or calls another in its place.
enum Turn {
    /// It returns, from within this many blocks.
    Return(u32),
    /// It calls another, which returns for it.
    Call,
    /// Its last operator.
    End,
}

impl Turn {
    /// What `operator`, within `nested` blocks, is of it.
    const fn of(operator: &Operator<'_>, nested: u32) -> Option<Self> {
        if matches!(operator, Operator::Return) {
            Some(Self::Return(nested))
        } else if matches!(
            operator,
            Operator::ReturnCall { .. }
                | Operator::ReturnCallIndirect { .. }
                | Operator::ReturnCallRef { .. }
        ) {
            Some(Self::Call)
        } else if nested == 0 && matches!(operator, Operator::End) {
            Some(Self::End)
        } else {
            None
        }
    }
}

/// Whether `operator` begins what ends with an `end` of its own.
const fn begins_a_block(operator: &Operator<'_>) -> bool {
    matches!(
        operator,
        Operator::Block { .. }
            | Operator::Loop { .. }
            | Operator::If { .. }
            | Operator::TryTable { .. }
    )
}

/// The bytes of a function as they were, which begin at `from` in what they
/// are read of.
struct Copied<'a> {
    bytes: &'a [u8],
    from: u64,
}

impl<'a> Copied<'a> {
    /// What it declares ahead of its operators, which begin at `begins`, and
    /// one number more behind the locals that it has.
    fn with_a_local(&self, begins: u64) -> Result<Vec<u8>, Uncounted> {
        let mut declared = BinaryReader::new(self.within(self.from..begins)?, 0);
        let groups = declared.read_var_u32()?;
        let mut code = Vec::with_capacity(self.bytes.len());
        groups.saturating_add(1).encode(&mut code);
        code.extend_from_slice(declared.read_bytes(declared.bytes_remaining())?);
        1_u32.encode(&mut code);
        ValType::I32.encode(&mut code);
        Ok(code)
    }

    /// The bytes at `range`.
    fn within(&self, range: Range<u64>) -> Result<&'a [u8], Uncounted> {
        let of = |at: u64| {
            at.checked_sub(self.from)
                .and_then(|at| usize::try_from(at).ok())
        };
        let range = of(range.start).zip(of(range.end));
        range
            .and_then(|(start, end)| self.bytes.get(start..end))
            .ok_or(Uncounted::Torn)
    }
}
