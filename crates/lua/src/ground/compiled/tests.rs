use std::cell::Cell;

use mlua::{Function, Lua, Table};
use oleaph_storage::Digest;

use super::{Compiled, MOST, MOST_BYTES, Source};

fn source(index: usize) -> Source {
    Source::Script(Digest::of(&index.to_be_bytes()))
}

fn env(lua: &Lua, x: i64) -> Table {
    let env = lua.create_table().unwrap();
    env.raw_set("x", x).unwrap();
    env
}

/// Compiles `return x`, reporting that it took `cost`.
fn costing(lua: &Lua, cost: usize) -> impl FnOnce(Table) -> mlua::Result<(Function, usize)> + '_ {
    move |env| {
        let function = lua.load("return x").set_environment(env).into_function()?;
        Ok((function, cost))
    }
}

/// What getting the chunk of `source` spared: zero when it was compiled.
fn spared(compiled: &Compiled, lua: &Lua, source: Source) -> usize {
    compiled.begin();
    let _chunk = compiled
        .chunk(source, env(lua, 0), costing(lua, 100))
        .unwrap();
    compiled.spared()
}

#[test]
fn a_chunk_compiled_once_runs_in_the_environment_of_each_call() {
    let lua = Lua::new();
    let compiled = Compiled::default();
    let count = Cell::new(0_u32);
    let counting = |env: Table| {
        count.set(count.get().saturating_add(1));
        costing(&lua, 100)(env)
    };
    compiled.begin();
    let first = compiled.chunk(source(0), env(&lua, 1), counting).unwrap();
    assert_eq!(compiled.spared(), 0, "compiled now: nothing spared");
    assert_eq!(first.call::<i64>(()).unwrap(), 1);
    let again = compiled.chunk(source(0), env(&lua, 2), counting).unwrap();
    let _twice = compiled.chunk(source(0), env(&lua, 2), counting).unwrap();
    assert_eq!(
        compiled.spared(),
        200,
        "kept: what compiling it took, each time"
    );
    assert_eq!(again.call::<i64>(()).unwrap(), 2);
    assert_eq!(count.get(), 1, "compiled once");
    let library = Source::Library(Digest::of(&0_usize.to_be_bytes()));
    assert_eq!(
        spared(&compiled, &lua, library),
        0,
        "a library is not the script of its digest"
    );
}

#[test]
fn past_its_bounds_a_state_lets_every_chunk_go() {
    let lua = Lua::new();
    let compiled = Compiled::default();
    for index in 0..MOST {
        let _spared = spared(&compiled, &lua, source(index));
    }
    assert_eq!(
        spared(&compiled, &lua, source(0)),
        100,
        "up to the bound, every chunk is kept"
    );
    let _past = spared(&compiled, &lua, source(MOST));
    assert_eq!(
        spared(&compiled, &lua, source(0)),
        0,
        "one past, the rest went"
    );
}

#[test]
fn chunks_past_the_bytes_let_the_others_go() {
    let lua = Lua::new();
    let compiled = Compiled::default();
    let large = MOST_BYTES.saturating_add(1);
    let _large = compiled
        .chunk(source(0), env(&lua, 0), costing(&lua, large))
        .unwrap();
    assert_eq!(
        spared(&compiled, &lua, source(0)),
        0,
        "past the bytes alone"
    );
    let half = MOST_BYTES.div_euclid(2).saturating_add(1);
    let _first = compiled
        .chunk(source(1), env(&lua, 0), costing(&lua, half))
        .unwrap();
    assert_eq!(
        spared(&compiled, &lua, source(1)),
        half,
        "alone, it is kept"
    );
    let _second = compiled
        .chunk(source(2), env(&lua, 0), costing(&lua, half))
        .unwrap();
    assert_eq!(spared(&compiled, &lua, source(1)), 0, "two pass the bytes");
}

#[test]
fn chunks_up_to_the_bytes_are_kept() {
    let lua = Lua::new();
    let compiled = Compiled::default();
    let _whole = compiled
        .chunk(source(0), env(&lua, 0), costing(&lua, MOST_BYTES))
        .unwrap();
    assert_eq!(
        spared(&compiled, &lua, source(0)),
        MOST_BYTES,
        "the bytes alone"
    );
    let halves = Compiled::default();
    let half = MOST_BYTES.div_euclid(2);
    for index in 1..=2 {
        let _half = halves
            .chunk(source(index), env(&lua, 0), costing(&lua, half))
            .unwrap();
    }
    assert_eq!(
        spared(&halves, &lua, source(1)),
        half,
        "two make the bytes"
    );
}
