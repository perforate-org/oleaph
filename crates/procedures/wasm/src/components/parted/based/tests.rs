use std::pin::pin;
use std::task::{Context, Poll, Waker};

use wasmparser::{ElementItems, Parser, Payload};
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Module, Store};

use super::super::Parted;
use crate::components::depth::{counted, is_too_deep};
use crate::limits::Limits;

/// An app as its text says, but for what `replacing` puts in the place of some
/// of it. Its first three functions are shared: `$tock`, which asks the host;
/// `$out`, which calls one of the app's; and `$deep`, which calls itself, and
/// others by the table.
fn app(replacing: &[(&str, &str)]) -> Vec<u8> {
    let mut text = include_str!("app.wat").to_owned();
    for (from, to) in replacing {
        assert!(text.contains(from), "{from} is in the app");
        text = text.replace(from, to);
    }
    let mut component = wat::parse_str(&text).unwrap();
    let shared = b"\x0doleaph:shared\x03";
    component.extend_from_slice(&[0, u8::try_from(shared.len()).unwrap()]);
    component.extend_from_slice(shared);
    counted(&component).unwrap()
}

/// Another app that shares the functions of [`app`]: it has more types, functions
/// of the host in another order, other functions, and other data.
fn other() -> Vec<u8> {
    app(&[
        (";; types", "(type (func (param f64 f64)))"),
        (
            r#"(import "host" "tick" (func $tick (result i32)))
    (import "host" "tock" (func $host_tock (result i32)))"#,
            r#"(import "host" "tock" (func $host_tock (result i32)))
    (import "host" "unused" (func $unused (param i64)))
    (import "host" "tick" (func $tick (result i32)))"#,
        ),
        (
            ";; functions",
            "(func $more (result i32) call $tock call $tick i32.add)",
        ),
        ("i32.const 1234", "call $more i32.const 200 i32.add"),
        (
            "global $first (mut i32) (i32.const 7)",
            "global $first (mut i32) (i32.const 8)",
        ),
        (
            "(elem (i32.const 16) func",
            "(elem (i32.const 16) func (; as it was ;)",
        ),
        ("$twice $thrice", "$twice $thrice $more"),
        ("\\05", "\\06"),
    ])
}

fn engine() -> Engine {
    Engine::new(&Limits::default().config()).unwrap()
}

/// What `future`, which waits on nothing, comes to.
fn ready<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(done) => done,
        Poll::Pending => panic!("it waits"),
    }
}

/// What `run` of `component` says of each of `given`, one after the other in one
/// instance, when it imports `code`.
fn run(
    engine: &Engine,
    component: &[u8],
    code: Option<&Parted>,
    given: &[u32],
) -> Vec<Result<u32, wasmtime::Error>> {
    let component = Component::new(engine, component).unwrap();
    let mut linker = Linker::new(engine);
    if let Some(parted) = code {
        let module = Module::new(engine, parted.code()).unwrap();
        linker.root().module(parted.name(), &module).unwrap();
    }
    let mut store = Store::new(engine, ());
    store.set_fuel(1 << 40).unwrap();
    let instance = ready(linker.instantiate_async(&mut store, &component)).unwrap();
    let run = instance
        .get_typed_func::<(u32,), (u32,)>(&mut store, "run")
        .unwrap();
    let say = |one: &u32| ready(run.call_async(&mut store, (*one,))).map(|(said,)| said);
    given.iter().map(say).collect()
}

/// Whether `module` exports `name`.
fn exports(module: &[u8], name: &str) -> bool {
    Parser::new(0).parse_all(module).any(|payload| {
        if let Payload::ExportSection(exports) = payload.unwrap() {
            exports
                .into_iter()
                .any(|export| export.unwrap().name == name)
        } else {
            false
        }
    })
}

/// How many functions `module` puts in a table as it starts.
fn filled(module: &[u8]) -> u32 {
    let filled = Parser::new(0).parse_all(module).map(|payload| {
        let Payload::ElementSection(elements) = payload.unwrap() else {
            return 0;
        };
        let counts = elements
            .into_iter()
            .map(|element| match element.unwrap().items {
                ElementItems::Functions(functions) => functions.count(),
                ElementItems::Expressions(..) => 0,
            });
        counts.sum()
    });
    filled.sum()
}

/// Whether the code of `parted` is the shared functions alone.
fn is_based(parted: &Parted) -> bool {
    exports(parted.code(), "f2") && !exports(parted.code(), "run")
}

#[test]
fn apps_that_share_functions_share_their_code_and_run_as_they_would_whole() {
    let engine = engine();
    let given = [0, 1, 2, 3, 4, 5, 6, 7, 8];
    let mut names = Vec::new();
    let mut said = Vec::new();
    for whole in [app(&[]), other()] {
        let parted = Parted::of(&whole).unwrap();
        assert!(is_based(&parted), "parted into a base and an app");
        assert!(!exports(parted.code(), "f3"), "of three functions");
        assert_eq!(filled(parted.code()), 3, "it puts them in the table itself");
        let alone = run(&engine, &whole, None, &given);
        let alone: Vec<_> = alone.into_iter().map(Result::unwrap).collect();
        let shared = run(&engine, parted.component(), Some(&parted), &given);
        let shared: Vec<_> = shared.into_iter().map(Result::unwrap).collect();
        assert_eq!(shared, alone);
        names.push(parted.name().to_owned());
        said.push(alone);
    }
    assert_eq!(names[0], names[1], "of the same code");
    let differ = said[0].iter().zip(&said[1]).all(|(one, two)| one != two);
    assert!(differ, "{said:?}");
}

#[test]
fn a_call_that_goes_too_deep_in_the_base_is_told_so() {
    let engine = engine();
    let parted = Parted::of(&app(&[])).unwrap();
    let said = run(&engine, parted.component(), Some(&parted), &[1_000_000]);
    let [Err(failed)] = said.as_slice() else {
        panic!("it returned: {said:?}");
    };
    assert!(is_too_deep(failed), "{failed:?}");
}

#[test]
fn an_app_whose_table_is_just_large_enough_parts() {
    // The base calls two of the app's functions, and the one that ends calls which go
    // too deep, by the slots 1 to 3.
    let first = app(&[
        ("(elem (i32.const 16)", "(elem (i32.const 4)"),
        ("(; slot ;) 16", "4"),
    ]);
    // Seven functions fill the last slots.
    let last = app(&[
        ("(elem (i32.const 16)", "(elem (i32.const 65529)"),
        ("(; slot ;) 16", "65529"),
        ("(table 32 funcref)", "(table 65536 funcref)"),
    ]);
    for whole in [first, last] {
        let parted = Parted::of(&whole).unwrap();
        assert!(is_based(&parted));
        let engine = engine();
        let shared = run(&engine, parted.component(), Some(&parted), &[3]);
        let alone = run(&engine, &whole, None, &[3]);
        assert_eq!(shared[0].as_ref().unwrap(), alone[0].as_ref().unwrap());
    }
}

#[test]
fn an_app_that_the_base_could_not_serve_alike_has_all_of_its_code_shared() {
    let table = "(table 32 funcref)";
    let functions = ";; functions";
    for replacing in [
        // Its table: another, too large, one that begins with a function.
        (table, "(table 32 funcref) (table 1 funcref)"),
        (table, "(table 65537 funcref)"),
        (functions, "(table 32 externref)"),
        // What is in it: too far on, on the slots of the base's calls, in parts, at
        // a place that a global says, or by expressions.
        ("(elem (i32.const 16)", "(elem (i32.const 3)"),
        (functions, "(elem (i32.const 0) func $twice)"),
        (functions, "(elem func $twice)"),
        // How it is used.
        (functions, "(func (result i32) table.size)"),
        (
            functions,
            "(func (result i32) ref.null func i32.const 1 table.grow)",
        ),
        (functions, "(func (drop (ref.func $twice)))"),
        (functions, "(func (elem.drop 0))"),
        (
            functions,
            "(func (table.init 0 (i32.const 0) (i32.const 0) (i32.const 0)))",
        ),
        // Its globals: one that stays, one that holds no number.
        (functions, "(global i32 (i32.const 1))"),
        (functions, "(global (mut funcref) (ref.null func))"),
        (functions, "(global (mut v128) (v128.const i64x2 0 0))"),
        (
            functions,
            "(global (mut i32) (i32.add (i32.const 1) (i32.const 2)))",
        ),
        // A function that takes what a type of the module says.
        (functions, "(func (param (ref null $number)))"),
        // It does something as it starts, or throws.
        (functions, "(func $start) (start $start)"),
        (functions, "(tag)"),
        // It is there twice.
        (
            "(; again ;)",
            r#"(core instance (instantiate $main (with "host" (instance $host))))"#,
        ),
    ] {
        let parted = Parted::of(&app(&[replacing])).unwrap();
        assert!(!is_based(&parted), "{replacing:?}");
        assert!(exports(parted.code(), "run"), "{replacing:?}");
    }
    let imported = app(&[(";; types", r#"(import "host" "one" (global (mut i32)))"#)]);
    assert!(!is_based(&Parted::of(&imported).unwrap()));
}

#[test]
fn a_component_says_how_many_functions_it_shares() {
    let whole = app(&[]);
    // It has seven functions and the one that ends calls which go too deep.
    for (shared, based) in [(0, false), (1, true), (7, true), (8, false), (127, false)] {
        let mut whole = whole.clone();
        *whole.last_mut().unwrap() = shared;
        let parted = Parted::of(&whole).unwrap();
        assert_eq!(exports(parted.code(), "f0"), based, "{shared}");
        let component = Component::new(&engine(), parted.component());
        assert!(component.is_ok(), "{shared}: {:?}", component.err());
    }
}
