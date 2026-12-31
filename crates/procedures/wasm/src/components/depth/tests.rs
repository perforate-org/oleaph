use std::pin::pin;
use std::task::{Context, Poll, Waker};

use wasm_encoder::{
    Alias, BlockType, CodeSection, Component, ComponentAliasSection, ComponentExportKind,
    ComponentImportSection, ComponentInstanceSection, ComponentOuterAliasKind, ComponentTypeRef,
    CoreTypeSection, ExportKind, ExportSection, Function, FunctionSection, InstanceSection,
    Instruction, MemorySection, MemoryType, ModuleArg, ModuleType, NestedComponentSection,
    RawSection, TypeSection, ValType,
};
use wasmtime::{Engine, Instance, Store, Trap, Val};

use super::module::Module;
use super::{Uncounted, counted, is_too_deep};
use crate::limits::{CORE_IN_ONE, Limits, MOST};

const I64: ValType = ValType::I64;

/// A module of the one function `code`, of an `i64` and what `locals` says,
/// which calls itself as function 0, exported as `f`. It has a memory.
fn module(results: &[ValType], locals: &[(u32, ValType)], code: &[Instruction<'_>]) -> Vec<u8> {
    let mut types = TypeSection::new();
    types.ty().function([I64], results.iter().copied());
    let mut functions = FunctionSection::new();
    let _function = functions.function(0);
    let mut memories = MemorySection::new();
    let _memory = memories.memory(MemoryType {
        minimum: 1,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    let mut exports = ExportSection::new();
    let _export = exports.export("f", ExportKind::Func, 0);
    let mut function = Function::new(locals.iter().copied());
    for instruction in code {
        let _written = function.instruction(instruction);
    }
    let _end = function.instruction(&Instruction::End);
    let mut codes = CodeSection::new();
    let _code = codes.function(&function);
    let mut module = wasm_encoder::Module::new();
    let _module = module
        .section(&types)
        .section(&functions)
        .section(&memories)
        .section(&exports)
        .section(&codes);
    module.finish()
}

/// `module`, its functions within `share`, ready to be called as a component's
/// are.
struct Running {
    store: Store<()>,
    instance: Instance,
}

impl Running {
    fn of(module: &[u8], share: u32) -> Self {
        let counted = Module::read(module).unwrap().counted(share).unwrap();
        let engine = Engine::new(&Limits::default().config()).unwrap();
        let compiled = wasmtime::Module::new(&engine, counted).unwrap();
        let mut store = Store::new(&engine, ());
        store.set_fuel(1 << 40).unwrap();
        let instance = ready(Instance::new_async(&mut store, &compiled, &[])).unwrap();
        Self { store, instance }
    }

    /// What `f` returns for `given`: `N` numbers.
    fn call<const N: usize>(&mut self, given: i64) -> Result<[i64; N], wasmtime::Error> {
        let function = self.instance.get_func(&mut self.store, "f").unwrap();
        let mut results = [const { Val::I64(0) }; N];
        let given = [Val::I64(given)];
        ready(function.call_async(&mut self.store, &given, &mut results))?;
        Ok(results.map(|result| result.unwrap_i64()))
    }
}

/// What `future`, which waits on nothing, comes to.
fn ready<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(done) => done,
        Poll::Pending => panic!("it waits"),
    }
}

/// The instructions that call `f` for one less than its argument, unless
/// that is 0: `last` stands in the block of the case that it is.
fn less<'a>(last: &[Instruction<'a>], then: &[Instruction<'a>]) -> Vec<Instruction<'a>> {
    [
        &[
            Instruction::LocalGet(0),
            Instruction::I64Eqz,
            Instruction::If(BlockType::Empty),
        ],
        last,
        &[
            Instruction::End,
            Instruction::LocalGet(0),
            Instruction::I64Const(1),
            Instruction::I64Sub,
        ],
        then,
    ]
    .concat()
}

/// Whether the call that failed so went too deep by its own count, not for
/// the machine.
fn counted_out(error: &wasmtime::Error) -> bool {
    is_too_deep(error) && error.downcast_ref::<Trap>() == Some(&Trap::UnreachableCodeReached)
}

/// How deep `f` of `running` goes, called for as deep as it is told.
fn deepest(running: &mut Running) -> i64 {
    let deep = |depth: &i64| running.call::<1>(*depth).is_err();
    (0..1000).find(deep).unwrap()
}

#[test]
fn a_function_goes_as_deep_as_its_weight_goes_into_the_share() {
    // It holds two operands at once and one local, computes something, and
    // is called: 7 slots.
    let code = less(
        &[Instruction::I64Const(7), Instruction::Return],
        &[Instruction::Call(0)],
    );
    let module = module(&[I64], &[], &code);
    for (share, deep) in [(7, 1), (69, 9), (70, 10), (71, 10)] {
        let mut running = Running::of(&module, share);
        assert_eq!(deepest(&mut running), deep, "within {share}");
        let failed = running.call::<1>(deep).unwrap_err();
        assert!(counted_out(&failed), "{failed:?}");
    }
    let failed = Running::of(&module, 6).call::<1>(0).unwrap_err();
    assert!(counted_out(&failed), "not even once: {failed:?}");
}

#[test]
fn a_function_gives_back_what_it_took_however_it_ends() {
    let seven = Instruction::I64Const(7);
    let ends = [
        vec![seven.clone(), Instruction::Return],
        vec![seven.clone(), Instruction::Br(1)],
        vec![
            Instruction::Block(BlockType::Empty),
            Instruction::Loop(BlockType::Empty),
            seven.clone(),
            Instruction::Return,
            Instruction::End,
            Instruction::End,
        ],
        vec![
            seven.clone(),
            Instruction::I32Const(1),
            Instruction::BrIf(1),
            Instruction::Drop,
        ],
        vec![
            seven.clone(),
            Instruction::I32Const(0),
            Instruction::BrTable([1_u32].as_slice().into(), 1),
        ],
    ];
    for last in ends {
        let module = module(&[I64], &[], &less(&last, &[Instruction::Call(0)]));
        let mut running = Running::of(&module, 100);
        for _ in 0..50 {
            assert_eq!(running.call(9).unwrap(), [7], "{last:?}");
        }
    }
}

#[test]
fn a_function_of_several_results_counts_too() {
    let two = [Instruction::I64Const(7), Instruction::I64Const(8)];
    let last = [&two[..], &[Instruction::Return]].concat();
    let module = module(&[I64, I64], &[], &less(&last, &[Instruction::Call(0)]));
    let mut running = Running::of(&module, 100);
    for _ in 0..50 {
        assert_eq!(running.call(9).unwrap(), [7, 8]);
    }
    assert!(counted_out(&running.call::<2>(100).unwrap_err()));
}

#[test]
fn a_function_that_another_takes_the_place_of_is_not_counted_any_more() {
    let last = [Instruction::I64Const(7), Instruction::Return];
    let module = module(&[I64], &[], &less(&last, &[Instruction::ReturnCall(0)]));
    assert_eq!(Running::of(&module, 20).call(100_000).unwrap(), [7]);
}

#[test]
fn only_a_large_function_counts_when_it_calls_none() {
    let code = [Instruction::LocalGet(0)];
    // The slots of its call, its argument and its operand, and the locals.
    let of = |locals| module(&[I64], &[(locals, I64)], &code);
    assert_eq!(Running::of(&of(1019), 0).call(3).unwrap(), [3], "light");
    let failed = Running::of(&of(1020), 0).call::<1>(3).unwrap_err();
    assert!(counted_out(&failed), "large: {failed:?}");
    let enough = Running::of(&of(1020), 1025).call(3);
    assert_eq!(enough.unwrap(), [3]);
}

/// Numbers that no two of are alike, and that no machine makes from another.
fn odd(at: i64) -> i64 {
    at.wrapping_mul(0x5851_F42D_4C95_7F2D) | 1
}

/// A function that keeps `kept` products across each call of itself, which
/// it writes out before the call and behind it, so that a compiler finds
/// them again.
fn keeping(kept: i64) -> Vec<u8> {
    let write = (0..kept).flat_map(|at| {
        [
            Instruction::I32Const(0),
            Instruction::LocalGet(0),
            Instruction::I64Const(odd(at)),
            Instruction::I64Mul,
            Instruction::I64Store(wasm_encoder::MemArg {
                offset: 0,
                align: 3,
                target: wasm_encoder::MemArgTarget::Memory(0),
                ordering: None,
            }),
        ]
    });
    let write = write.collect::<Vec<_>>();
    let deeper = [
        Instruction::LocalGet(0),
        Instruction::I64Const(1),
        Instruction::I64Sub,
        Instruction::Call(0),
        Instruction::Drop,
    ];
    let end = [Instruction::LocalGet(0)];
    module(&[I64], &[], &[&write[..], &deeper, &write, &end].concat())
}

/// A function that makes `locals` before a call of itself, each of the
/// product that `made` turns into it, and uses each behind the call, as
/// `used` turns it back.
fn holding((locals, ty): (u32, ValType), [made, used]: [&[Instruction<'static>]; 2]) -> Vec<u8> {
    let write = |local: u32| {
        let product = [
            Instruction::LocalGet(0),
            Instruction::I64Const(odd(i64::from(local))),
            Instruction::I64Mul,
        ];
        [&product, made, &[Instruction::LocalSet(local)]].concat()
    };
    let read = |local| {
        [
            &[Instruction::LocalGet(local)],
            used,
            &[Instruction::I64Xor],
        ]
        .concat()
    };
    let call = [Instruction::LocalGet(0), Instruction::Call(0)];
    let makes = (1..=locals).flat_map(write).collect::<Vec<_>>();
    let reads = (1..=locals).flat_map(read).collect::<Vec<_>>();
    module(
        &[I64],
        &[(locals, ty)],
        &[&makes[..], &call, &reads].concat(),
    )
}

//= docs/apps.md#limits
//# How deep they are is counted, not left to the stack of the machine, so a
//# call goes as deep on every node, whatever its processor.
#[test]
fn no_function_fills_the_stack_of_the_machine_before_it_is_counted_out() {
    let hungry = [
        ("nothing", holding((0, I64), [&[], &[]])),
        ("locals", holding((1000, I64), [&[], &[]])),
        (
            "vectors",
            holding(
                (1000, ValType::V128),
                [
                    &[Instruction::I64x2Splat],
                    &[Instruction::I64x2ExtractLane(1)],
                ],
            ),
        ),
        ("a few products", keeping(100)),
        ("many products", keeping(20_000)),
    ];
    for (what, module) in hungry {
        let failed = Running::of(&module, MOST).call::<1>(0).unwrap_err();
        assert!(counted_out(&failed), "{what}: {failed:?}");
    }
}

#[test]
fn a_call_that_fills_the_stack_of_the_machine_went_too_deep_too() {
    assert!(is_too_deep(&Trap::StackOverflow.into()));
    assert!(!is_too_deep(&Trap::UnreachableCodeReached.into()), "whose?");
    assert!(!is_too_deep(&Trap::OutOfFuel.into()));
}

/// A module with a function of so many `operators`.
fn coded(operators: usize) -> Vec<u8> {
    let code = [Instruction::LocalGet(0), Instruction::Drop];
    let code = code.iter().cycle().take(operators);
    module(&[], &[], &code.cloned().collect::<Vec<_>>())
}

/// Instantiates each of `modules`, by number.
fn instances(modules: &[u32]) -> InstanceSection {
    let mut instances = InstanceSection::new();
    for module in modules {
        let _instance = instances.instantiate(*module, std::iter::empty::<(&str, ModuleArg)>());
    }
    instances
}

/// A component of `modules`, which instantiates those that `run` numbers.
fn component(modules: &[Vec<u8>], run: &[u32]) -> Component {
    let mut component = Component::new();
    for data in modules {
        let _module = component.section(&RawSection { id: 1, data });
    }
    let _instances = component.section(&instances(run));
    component
}

/// What each module of `component` may go down to, in the order they are in,
/// once it counts: it has to be valid.
fn shares(component: Component) -> Vec<i32> {
    let counted = counted(&component.finish()).unwrap();
    let mut validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
    let _types = validator.validate_all(&counted).unwrap();
    let payloads = wasmparser::Parser::new(0).parse_all(&counted);
    let globals = payloads.filter_map(|payload| {
        if let wasmparser::Payload::GlobalSection(globals) = payload.unwrap() {
            return globals.into_iter().last();
        }
        None
    });
    let share = globals.map(|global| {
        let mut begins = global.unwrap().init_expr.get_operators_reader();
        if let wasmparser::Operator::I32Const { value } = begins.read().unwrap() {
            return value;
        }
        panic!("no number to begin with")
    });
    share.collect()
}

#[test]
fn the_modules_of_a_component_share_the_depth_by_their_code() {
    let most = MOST.cast_signed();
    assert_eq!(shares(component(&[coded(6400)], &[0])), [most], "alone");
    let [main, shim] = shares(component(&[coded(6400), coded(30)], &[0, 1]))[..] else {
        panic!("two modules");
    };
    assert!(main > most.div_euclid(100) * 95, "{main}");
    assert!(shim > most.div_euclid(100), "{shim}");
    assert!((most - 2..=most).contains(&(main + shim)), "all of it");
    let halves = shares(component(&[coded(640), coded(640)], &[0, 1]));
    assert_eq!(halves, [most.div_euclid(2); 2]);
}

#[test]
fn a_module_gets_less_the_more_often_it_is_instantiated() {
    let most = MOST.cast_signed();
    let twice = shares(component(&[coded(640)], &[0, 0]));
    assert_eq!(twice, [most.div_euclid(2)]);
    let none = shares(component(&[coded(640)], &[]));
    assert_eq!(none, [most], "as if once: another may");
    // A component within one, which it instantiates three times, with a module
    // of its own.
    let within = component(&[coded(640)], &[0]);
    let mut outer = component(&[coded(640)], &[0]);
    let mut run = ComponentInstanceSection::new();
    for _ in 0..3 {
        let _instance = run.instantiate(0, std::iter::empty::<(&str, ComponentExportKind, u32)>());
    }
    let _outer = outer
        .section(&NestedComponentSection(&within))
        .section(&run);
    assert_eq!(shares(outer), [most.div_euclid(4); 2]);
}

#[test]
fn a_module_that_components_hand_on_gets_what_the_most_instances_leave() {
    let least = MOST.div_euclid(CORE_IN_ONE).cast_signed();
    let mut within = Component::new();
    let _within = within.section(&from_outside()).section(&instances(&[0]));
    let mut outer = component(&[coded(640)], &[0]);
    let mut run = ComponentInstanceSection::new();
    let _instance = run.instantiate(0, std::iter::empty::<(&str, ComponentExportKind, u32)>());
    let _outer = outer
        .section(&NestedComponentSection(&within))
        .section(&run);
    assert_eq!(shares(outer), [least]);
}

/// The module of another component around it, numbered 0.
fn from_outside() -> ComponentAliasSection {
    let mut aliases = ComponentAliasSection::new();
    let _alias = aliases.alias(Alias::Outer {
        kind: ComponentOuterAliasKind::CoreModule,
        count: 1,
        index: 0,
    });
    aliases
}

#[test]
fn a_component_that_runs_its_own_modules_alone_shares_all_among_them() {
    let most = MOST.cast_signed();
    let own = coded(640);
    let own = RawSection { id: 1, data: &own };
    // Its own is numbered after the one that it gets, and runs twice.
    let run = instances(&[1, 1]);
    let mut types = CoreTypeSection::new();
    types.ty().module(&ModuleType::new());
    let mut imports = ComponentImportSection::new();
    let _import = imports.import("another", ComponentTypeRef::Module(0));
    let mut importing = Component::new();
    let _importing = importing.section(&types).section(&imports);
    let _whole = importing.section(&own).section(&run);
    assert_eq!(shares(importing), [most.div_euclid(2)]);

    let mut within = Component::new();
    let _within = within.section(&from_outside()).section(&own).section(&run);
    let mut outer = component(&[coded(640)], &[0]);
    let mut once = ComponentInstanceSection::new();
    let _instance = once.instantiate(0, std::iter::empty::<(&str, ComponentExportKind, u32)>());
    // An instance of no component does not count.
    let _none = once.export_items(std::iter::empty::<(&str, ComponentExportKind, u32)>());
    let _outer = outer
        .section(&NestedComponentSection(&within))
        .section(&once);
    assert_eq!(shares(outer), [most.div_euclid(3); 2]);
}

#[test]
fn what_is_no_component_is_not_counted() {
    for body in [&b""[..], b"not wasm", b"\0asm\x0d\0\x01\0\x01\x05"] {
        let failed = counted(body).unwrap_err();
        assert!(matches!(failed, Uncounted::Torn), "{failed:?}");
    }
    // A function that leaves nothing where it owes a number.
    let invalid = component(&[module(&[I64], &[], &[])], &[0]).finish();
    let failed = counted(&invalid).unwrap_err();
    assert!(matches!(failed, Uncounted::Invalid(_)), "{failed:?}");
}
