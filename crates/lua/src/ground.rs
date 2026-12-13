//! The Lua state scripts run in, one after another, each in an
//! environment of its own.
//!
//! A state costs far more to open than a short script costs to run, so
//! a thread keeps one ([`Ground`]) and runs each script in it. Every
//! replica must still come to what a state opened for the script alone
//! comes to ([`Ground::run`] there is the rule). Two things could tell
//! a kept state from a new one:
//!
//! - What scripts before left in it. No script reaches what another
//!   sees: each runs in an environment of its own, whose libraries are
//!   empty tables that look up the shared ones, whose metatables are
//!   hidden, and the string metatable is hidden too; `getfenv` and
//!   `setfenv`, which reach the environments of functions, are gone.
//! - How much memory it holds. The collector stops while a script runs,
//!   so a script holds what it allocates, collected or not, and the
//!   memory limit bounds that. A kept state allocates up to a little
//!   less than a new one would (strings it still holds, tables already
//!   grown), never more, so a script that stays well under the limit in
//!   one stays under it in a new one, and runs the same there. One that
//!   comes near the limit, or is refused memory, says so
//!   ([`Run::settles`]), and runs again in a new state, whose word goes.
//!   A refusal never stays unseen: `pcall` and `xpcall` pass it on.

use std::cell::Cell;
use std::rc::Rc;

use mlua::{
    Function, HookTriggers, Lua, LuaOptions, RegistryKey, StdLib, Table, Value, Variadic, VmState,
};
use oleaph_resp::{Local, Reply};
use oleaph_storage::{Call, Digest};

use crate::{HoldingBound, Limits, convert, random};

/// How many instructions run between counts.
const STRIDE: u32 = 1_000;

/// How much garbage a kept state may hold between scripts before it is
/// collected.
const SLACK: usize = 256 << 10;

/// How far under the memory limit a script stays for a kept state's
/// run to stand for a new one's: twice the garbage it may hold (strings
/// a new state would allocate again, and room its tables and stacks
/// grew to), and as much again for what else it grew.
const DOUBT: usize = 4 * SLACK;

/// What a refused allocation raises in Lua.
pub(crate) const STARVED: &str = "not enough memory";

/// Lua that seals a new state: it hides the string metatable, makes
/// `pcall` and `xpcall` pass a refused allocation on, and returns what
/// opens the environment of each script.
const SEAL: &str = r#"
local base, libraries, starved = ...
local pcall, xpcall, error = base.pcall, base.xpcall, base.error
local setmetatable, pairs, rawset = base.setmetatable, base.pairs, base.rawset
getmetatable("").__metatable = false
local function settle(ok, ...)
    if not ok and (...) == starved then
        error(starved, 0)
    end
    return ok, ...
end
base.pcall = function(f, ...)
    return settle(pcall(f, ...))
end
base.xpcall = function(f, handler)
    return settle(xpcall(f, function(fault)
        if fault == starved then
            return fault
        end
        return handler(fault)
    end))
end
local hidden = { __index = base, __metatable = false }
local views = {}
for name, library in pairs(libraries) do
    views[name] = { __index = library, __metatable = false }
end
return function(keys, argv, call, pcall_, random, randomseed)
    local env = { KEYS = keys, ARGV = argv }
    for name, view in pairs(views) do
        env[name] = setmetatable({}, view)
    end
    local redis, math = env.redis, env.math
    rawset(redis, "call", call)
    rawset(redis, "pcall", pcall_)
    rawset(math, "random", random)
    rawset(math, "randomseed", randomseed)
    env._G = env
    return setmetatable(env, hidden)
end
"#;

/// The globals a script never sees.
const UNSEEN: [&str; 12] = [
    "dofile",
    "loadfile",
    "load",
    "loadstring",
    "print",
    "collectgarbage",
    "module",
    "require",
    "newproxy",
    "gcinfo",
    "getfenv",
    "setfenv",
];

/// The libraries a script sees through a view of its own.
const LIBRARIES: [&str; 5] = ["string", "table", "math", "coroutine", "redis"];

/// A Lua state that runs scripts one after another, within `limits`.
pub(crate) struct Ground {
    lua: Lua,
    limits: Limits,
    /// How many instructions the running script may yet run.
    left: Rc<Cell<u64>>,
    /// Opens the environment of a script.
    open: RegistryKey,
    /// What the state holds with no garbage, as last collected.
    floor: Cell<usize>,
}

/// Whether a script running was refused an allocation, so far.
struct Hunger(Cell<Starved>);

impl Hunger {
    const fn new() -> Self {
        Self(Cell::new(Starved::Never))
    }

    /// `result`, noted if it is a refused allocation.
    fn noted<T>(&self, result: mlua::Result<T>) -> mlua::Result<T> {
        if let Err(error) = &result
            && crate::starved(error)
        {
            self.0.set(Starved::Once);
        }
        result
    }
}

/// A script to run: its body, the call that names it, and the moment,
/// in milliseconds, it runs at.
#[derive(Clone, Copy)]
pub(crate) struct Task<'task> {
    body: &'task [u8],
    call: &'task Call,
    now: u64,
}

impl<'task> Task<'task> {
    pub(crate) const fn new(body: &'task [u8], call: &'task Call, now: u64) -> Self {
        Self { body, call, now }
    }
}

/// What a script came to in a [`Ground`].
pub(crate) struct Run {
    reply: Result<Reply, Reply>,
    /// What it allocated.
    allocated: usize,
    /// Whether an allocation was refused.
    starved: Starved,
}

/// Whether an allocation a script asked for was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Starved {
    Never,
    Once,
}

impl Run {
    /// Whether a new state would come to the same, when `self` ran in a
    /// kept one within `limits`: no allocation was refused, and the
    /// script stayed far enough under the limit.
    pub(crate) fn settles(&self, limits: Limits) -> bool {
        self.starved == Starved::Never
            && self
                .allocated
                .checked_add(DOUBT)
                .is_some_and(|reach| reach <= limits.memory())
    }

    /// Its reply, or the error it ended with.
    pub(crate) fn into_reply(self) -> Result<Reply, Reply> {
        self.reply
    }
}

impl Ground {
    /// A new state for scripts within `limits`.
    pub(crate) fn new(limits: Limits) -> mlua::Result<Self> {
        let lua = Lua::new_with(
            StdLib::TABLE | StdLib::STRING | StdLib::MATH,
            LuaOptions::default(),
        )?;
        let left = Rc::new(Cell::new(limits.instructions()));
        let counted = Rc::clone(&left);
        lua.set_hook(
            HookTriggers::new().every_nth_instruction(STRIDE),
            move |_lua, _debug| {
                let now = counted.get().saturating_sub(u64::from(STRIDE));
                counted.set(now);
                if now == 0 {
                    return Err(mlua::Error::RuntimeError(
                        "ERR script ran past its instruction limit".to_owned(),
                    ));
                }
                Ok(VmState::Continue)
            },
        )?;
        let open = seal(&lua)?;
        let ground = Self {
            open: lua.create_registry_value(open)?,
            lua,
            limits,
            left,
            floor: Cell::new(0),
        };
        ground.tidy(0);
        Ok(ground)
    }

    /// The limits it runs scripts within.
    pub(crate) const fn limits(&self) -> Limits {
        self.limits
    }

    /// Runs `task` on `local`.
    pub(crate) fn run(
        &self,
        task: Task<'_>,
        local: &Local<'_, '_, impl HoldingBound + ?Sized>,
    ) -> Run {
        let hunger = Hunger::new();
        let before = self.lua.used_memory();
        self.left.set(self.limits.instructions());
        self.lua.gc_stop();
        let ran = self
            .lua
            .set_memory_limit(before.saturating_add(self.limits.memory()))
            .and_then(|_unlimited| self.script(task, local, &hunger));
        let allocated = self.lua.used_memory().saturating_sub(before);
        let _limit = self.lua.set_memory_limit(0);
        self.lua.gc_restart();
        let reply = hunger
            .noted(ran)
            .map(|value| convert::from_lua(&value))
            .map_err(|error| crate::failed(&error));
        self.tidy(SLACK);
        Run {
            reply,
            allocated,
            starved: hunger.0.get(),
        }
    }

    /// Runs `task` in an environment of its own, noting in `hunger` a
    /// refused allocation its commands meet.
    fn script(
        &self,
        task: Task<'_>,
        local: &Local<'_, '_, impl HoldingBound + ?Sized>,
        hunger: &Hunger,
    ) -> mlua::Result<Value> {
        let Task { body, call, now } = task;
        let lua = &self.lua;
        let open: Function = lua.registry_value(&self.open)?;
        let seed = random::seed(call, now);
        lua.scope(|scope| {
            let call_ = scope.create_function(move |state, args: Variadic<Value>| {
                hunger.noted(
                    crate::command(local, &args).and_then(|reply| crate::raised(state, reply)),
                )
            })?;
            let pcall_ = scope.create_function(move |state, args: Variadic<Value>| {
                hunger.noted(
                    crate::command(local, &args).and_then(|reply| convert::to_lua(state, reply)),
                )
            })?;
            let (random, randomseed) = random::functions(lua, seed)?;
            let env: Table = open.call((
                strings(lua, call.keys())?,
                strings(lua, call.args())?,
                call_,
                pcall_,
                random,
                randomseed,
            ))?;
            let chunk: Function = lua
                .load(body)
                .set_name("@user_script")
                .set_environment(env)
                .into_function()?;
            chunk.call::<Value>(())
        })
    }

    /// Collects the garbage when the state holds more than `slack` over
    /// what it held with none, until a collection frees no more (each
    /// may shrink the string table and stacks by half), and notes what
    /// it then holds.
    fn tidy(&self, slack: usize) {
        if self.lua.used_memory() <= self.floor.get().saturating_add(slack) {
            return;
        }
        loop {
            let before = self.lua.used_memory();
            if self.lua.gc_collect().is_err() {
                break;
            }
            if self.lua.used_memory() >= before {
                break;
            }
        }
        self.floor.set(self.lua.used_memory());
    }
}

/// Seals `lua` as the module documentation says: the function that
/// opens each script's environment.
fn seal(lua: &Lua) -> mlua::Result<Function> {
    let globals = lua.globals();
    for name in UNSEEN {
        globals.raw_remove(name)?;
    }
    globals.set("redis", helpers(lua)?)?;
    let libraries = lua.create_table()?;
    for name in LIBRARIES {
        libraries.raw_set(name, globals.raw_get::<Table>(name)?)?;
        globals.raw_remove(name)?;
    }
    lua.load(SEAL)
        .set_name("=seal")
        .call::<Function>((globals, libraries, STARVED))
}

/// The `redis` library but `call` and `pcall`.
fn helpers(lua: &Lua) -> mlua::Result<Table> {
    let redis: Table = lua
        .load(
            "return {
                error_reply = function(message) return { err = message } end,
                status_reply = function(message) return { ok = message } end,
                log = function() end,
            }",
        )
        .set_name("=redis")
        .eval()?;
    redis.set(
        "sha1hex",
        lua.create_function(|state, text: mlua::LuaString| {
            state.create_string(Digest::of(&text.as_bytes()).hex())
        })?,
    )?;
    Ok(redis)
}

/// `words` as a Lua sequence of strings.
fn strings(lua: &Lua, words: &[Vec<u8>]) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(words.len(), 0)?;
    for word in words {
        table.raw_push(lua.create_string(word)?)?;
    }
    Ok(table)
}

#[cfg(test)]
mod tests;
