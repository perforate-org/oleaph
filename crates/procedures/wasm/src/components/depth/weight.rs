//! What a function weighs: how much of the stack its compiled code may take,
//! as far as its Wasm says.

use wasmparser::{FuncValidator, Operator, ValType, WasmModuleResources};

use crate::limits::LIGHT;

/// The slots that a call takes of itself: where it returns to, the frame of
/// its caller, and what was left before it.
const CALL: u32 = 3;

/// How many operators that compute something weigh a slot. What each computes
/// may be kept past where the function drops it: moved out of a loop, or
/// used again where it would be computed again. That is 8 bytes, as many as
/// this part of the most that a slot stands for.
const COMPUTING: u32 = 32;

/// The slots that a value takes: a vector takes two.
const VECTOR: u32 = 2;

/// Whether a function calls another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Calls {
    None,
    Some,
}

/// What is known of a function's weight, as its operators are read.
#[derive(Debug)]
pub(super) struct Tally {
    locals: u32,
    /// The most operands that it holds at once.
    operands: u32,
    /// What an operand of it may take.
    operand: u32,
    computing: u32,
    calls: Calls,
}

/// How a function counts in the depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Weight {
    /// It ends the calls and is light: the stack has room for one such.
    Light,
    /// It takes this many slots while it runs.
    Slots(u32),
}

impl Tally {
    /// Of a function that has begun, whose locals `function` knows.
    pub(super) fn new<R: WasmModuleResources>(function: &FuncValidator<R>) -> Self {
        let locals = (0..function.len_locals()).map(|local| match function.get_local_type(local) {
            Some(ValType::V128) => VECTOR,
            _ => 1,
        });
        Self {
            locals: locals.sum(),
            operands: 0,
            operand: 1,
            computing: 0,
            calls: Calls::None,
        }
    }

    /// Reads `operator`, which `function` has just taken in.
    pub(super) fn read<R: WasmModuleResources>(
        &mut self,
        operator: &Operator<'_>,
        function: &FuncValidator<R>,
    ) {
        self.operands = self.operands.max(function.operand_stack_height());
        if calls(operator) {
            self.calls = Calls::Some;
        }
        if computes(operator) {
            self.computing = self.computing.saturating_add(1);
        }
        if function.get_operand_type(0) == Some(Some(ValType::V128)) {
            self.operand = VECTOR;
        }
    }

    /// What the function weighs, all of it read.
    pub(super) const fn weight(&self) -> Weight {
        let values = self
            .operands
            .saturating_add(self.computing.div_ceil(COMPUTING));
        let slots = values
            .saturating_mul(self.operand)
            .saturating_add(self.locals)
            .saturating_add(CALL);
        match self.calls {
            Calls::None if slots <= LIGHT => Weight::Light,
            Calls::None | Calls::Some => Weight::Slots(slots),
        }
    }
}

/// Whether `operator` calls a function.
const fn calls(operator: &Operator<'_>) -> bool {
    matches!(
        operator,
        Operator::Call { .. }
            | Operator::CallIndirect { .. }
            | Operator::CallRef { .. }
            | Operator::ReturnCall { .. }
            | Operator::ReturnCallIndirect { .. }
            | Operator::ReturnCallRef { .. }
    )
}

/// Whether `operator` computes a value that may be kept, be it the address
/// that it stores to: whole constants are written again, and the others move
/// values, or none.
const fn computes(operator: &Operator<'_>) -> bool {
    !matches!(
        operator,
        Operator::LocalGet { .. }
            | Operator::LocalSet { .. }
            | Operator::LocalTee { .. }
            | Operator::I32Const { .. }
            | Operator::I64Const { .. }
            | Operator::Drop
            | Operator::Nop
            | Operator::Unreachable
            | Operator::Block { .. }
            | Operator::Loop { .. }
            | Operator::If { .. }
            | Operator::Else
            | Operator::End
            | Operator::Br { .. }
            | Operator::BrIf { .. }
            | Operator::BrTable { .. }
            | Operator::Return
    )
}
