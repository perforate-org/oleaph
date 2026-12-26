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
use oleaph_storage::{Body, Call, Digest, Fuel, Registered, Writes};

use crate::hunger::{self, STARVED, Starved, noted};
use crate::{HoldingBound, Limits, convert, random};

use compiled::{Compiled, Source};

mod compiled;

/// How many instructions run between counts.
const STRIDE: u32 = 1_000;

/// The fuel of that many instructions: a Lua instruction takes about as
/// long as ten of the Wasm instructions a unit of fuel stands for.
const STRIDE_FUEL: u64 = 10_000;

/// How much garbage a kept state may hold between scripts before it is
/// collected.
const SLACK: usize = 256 << 10;

/// How far under the memory limit a script stays for a kept state's
/// run to stand for a new one's: twice the garbage it may hold (strings
/// a new state would allocate again, and room its tables and stacks
/// grew to), and as much again for what else it grew.
const DOUBT: usize = 4 * SLACK;

/// Lua that seals a new state: it hides the string metatable, makes
/// `pcall` and `xpcall` pass a refused allocation on, and returns what
/// opens the environment of each script, and what runs a library in one.
const SEAL: &str = r#"
local base, libraries, starved = ...
local pcall, xpcall, error = base.pcall, base.xpcall, base.error
local setmetatable, pairs, rawset, rawget = base.setmetatable, base.pairs, base.rawset, base.rawget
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
local views = {}
for name, library in pairs(libraries) do
    views[name] = { __index = library, __metatable = false }
end
-- A script's view of a library is made when it first reads the name,
-- in the environment of the script running, current: unless it set the
-- name before, so that a name it set to nil reads nil. own holds the
-- library names it read or set.
local current, own = nil, {}
setmetatable(base, { __index = function(_, name)
    local view = views[name]
    if view == nil or own[name] ~= nil then
        return nil
    end
    local made = setmetatable({}, view)
    own[name] = made
    rawset(current, name, made)
    return made
end })
local hidden = { __index = base, __metatable = false }
hidden.__newindex = function(env, name, value)
    if views[name] ~= nil and own[name] == nil then
        own[name] = true
    end
    rawset(env, name, value)
end
local open = function(keys, argv)
    local env = { KEYS = keys, ARGV = argv }
    env._G = env
    current, own = env, {}
    return setmetatable(env, hidden)
end
local type, select, tostring = base.type, base.select, base.tostring
local flags_known = {
    ["no-writes"] = true,
    ["allow-oom"] = true,
    ["allow-stale"] = true,
    ["no-cluster"] = true,
    ["allow-cross-slot-keys"] = true,
}
local function named(name)
    return name:find("^[A-Za-z0-9_]+$") ~= nil
end
local function registering(names, writes, found)
    return function(...)
        local count = select('#', ...)
        local name, callback, flags
        if count == 1 then
            local given = ...
            if type(given) ~= "table" then
                error("calling redis.register_function with a single argument is only applicable to Lua table (representing named arguments).", 2)
            end
            for key, value in pairs(given) do
                if type(key) ~= "string" then
                    error("named argument key given to register_function is not a string", 2)
                elseif key == "function_name" then
                    if type(value) ~= "string" then
                        error("function_name argument given to register_function must be a string", 2)
                    end
                    name = value
                elseif key == "callback" then
                    if type(value) ~= "function" then
                        error("callback argument given to register_function must be a function", 2)
                    end
                    callback = value
                elseif key == "flags" then
                    if type(value) ~= "table" then
                        error("flags argument to redis.register_function must be a table representing function flags", 2)
                    end
                    flags = value
                elseif key == "description" then
                    if type(value) ~= "string" then
                        error("description argument given to register_function must be a string", 2)
                    end
                else
                    error("unknown argument given to register_function", 2)
                end
            end
            if name == nil then
                error("redis.register_function must get a function name argument", 2)
            end
            if callback == nil then
                error("redis.register_function must get a callback argument", 2)
            end
        elseif count == 2 then
            name, callback = ...
            if type(name) ~= "string" then
                error("first argument to redis.register_function must be a string", 2)
            end
            if type(callback) ~= "function" then
                error("second argument to redis.register_function must be a function", 2)
            end
        else
            error("wrong number of arguments to redis.register_function", 2)
        end
        local never = false
        for _, flag in pairs(flags or {}) do
            if type(flag) ~= "string" or not flags_known[flag] then
                error("unknown flag given", 2)
            end
            never = never or flag == "no-writes"
        end
        if not named(name) then
            error("Function names can only contain letters, numbers, or underscores(_) and must be at least one character long", 2)
        end
        if found[name] then
            error("Function already exists in the library", 2)
        end
        found[name] = callback
        names[#names + 1] = name
        writes[#writes + 1] = never
    end
end
local function unregistering()
    error("redis.register_function can only be called on FUNCTION LOAD command", 2)
end
-- Runs a library's chunk in env, which then holds no KEYS or ARGV: the
-- names of the functions it registers and whether each never writes;
-- or, given wanted, what the function of that name replies.
local library = function(env, chunk, call, pcall_, wanted)
    local keys, argv = rawget(env, "KEYS"), rawget(env, "ARGV")
    rawset(env, "KEYS", nil)
    rawset(env, "ARGV", nil)
    local redis = env.redis
    local names, writes, found = {}, {}, {}
    rawset(redis, "register_function", registering(names, writes, found))
    local ok, fault = pcall(chunk)
    if not ok then
        if fault == starved then
            error(starved, 0)
        end
        error("ERR Error registering functions: " .. tostring(fault), 0)
    end
    if #names == 0 then
        error("ERR No functions registered", 0)
    end
    rawset(redis, "register_function", unregistering)
    if wanted == nil then
        return names, writes
    end
    local callback = found[wanted]
    if callback == nil then
        error("ERR Function not found", 0)
    end
    rawset(redis, "call", call)
    rawset(redis, "pcall", pcall_)
    return callback(keys, argv)
end
return open, library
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

/// Lua's libraries a script sees through a view of its own, as it sees
/// those of [`crate::library`].
const LIBRARIES: [&str; 5] = ["string", "table", "math", "coroutine", "redis"];

/// A Lua state that runs scripts one after another, within `limits`.
pub(crate) struct Ground {
    lua: Lua,
    limits: Limits,
    /// How many instructions the running script may yet run.
    left: Rc<Cell<u64>>,
    /// Opens the environment of a script.
    open: RegistryKey,
    /// Runs a library in an environment: registers its functions, and
    /// calls one.
    library: RegistryKey,
    /// What the state holds with no garbage, as last collected.
    floor: Cell<usize>,
    /// The chunks it compiled before.
    compiled: Compiled,
}

/// Code to compile: a script's body, or a library's.
#[derive(Clone, Copy)]
enum Code<'code> {
    Script(&'code [u8]),
    Library(&'code [u8]),
}

/// A script to run: its body, the call that names it, and the moment,
/// in milliseconds, it runs at.
#[derive(Clone, Copy)]
pub(crate) struct Task<'task> {
    body: Body<'task>,
    call: &'task Call,
    now: u64,
}

impl<'task> Task<'task> {
    pub(crate) const fn new(body: Body<'task>, call: &'task Call, now: u64) -> Self {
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
        let left = Rc::new(Cell::new(Fuel::DEFAULT.get()));
        let counted = Rc::clone(&left);
        lua.set_hook(
            HookTriggers::new().every_nth_instruction(STRIDE),
            move |_lua, _debug| {
                let now = counted.get().saturating_sub(STRIDE_FUEL);
                counted.set(now);
                if now == 0 {
                    return Err(mlua::Error::RuntimeError(
                        "ERR script ran past its instruction limit".to_owned(),
                    ));
                }
                Ok(VmState::Continue)
            },
        )?;
        let (open, library) = seal(&lua)?;
        let ground = Self {
            open: lua.create_registry_value(open)?,
            library: lua.create_registry_value(library)?,
            lua,
            limits,
            left,
            floor: Cell::new(0),
            compiled: Compiled::default(),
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
        hunger::watch(&self.lua);
        let before = self.lua.used_memory();
        self.left.set(task.body.fuel().get());
        self.compiled.begin();
        self.lua.gc_stop();
        let ran = self
            .lua
            .set_memory_limit(before.saturating_add(self.limits.memory()))
            .and_then(|_unlimited| self.script(task, local));
        let allocated = self
            .lua
            .used_memory()
            .saturating_sub(before)
            .saturating_add(self.compiled.spared());
        let _limit = self.lua.set_memory_limit(0);
        self.lua.gc_restart();
        let reply = noted(&self.lua, ran)
            .map(|value| convert::from_lua(&value))
            .map_err(|error| crate::failed(&error));
        let starved = hunger::watched(&self.lua);
        self.tidy(SLACK);
        Run {
            reply,
            allocated,
            starved,
        }
    }

    /// Runs `task` in an environment of its own.
    fn script(
        &self,
        task: Task<'_>,
        local: &Local<'_, '_, impl HoldingBound + ?Sized>,
    ) -> mlua::Result<Value> {
        let Task { body, call, now } = task;
        let lua = &self.lua;
        let (digest, body) = (body.digest(), body.bytes());
        random::begin(lua, random::seed(digest, call, now));
        lua.scope(|scope| {
            let call_ = scope.create_function(move |state, args: Variadic<Value>| {
                noted(
                    state,
                    crate::command(local, &args).and_then(|reply| crate::raised(state, reply)),
                )
            })?;
            let pcall_ = scope.create_function(move |state, args: Variadic<Value>| {
                noted(
                    state,
                    crate::command(local, &args).and_then(|reply| convert::to_lua(state, reply)),
                )
            })?;
            let env = self.open(strings(lua, call.keys())?, strings(lua, call.args())?)?;
            if let Some(name) = call.function_name() {
                let source = Source::Library(digest);
                let chunk = self.kept_chunk(Code::Library(body), source, env.clone())?;
                let library: Function = lua.registry_value(&self.library)?;
                return library.call((env, chunk, call_, pcall_, lua.create_string(name)?));
            }
            let redis: Table = env.get("redis")?;
            redis.raw_set("call", call_)?;
            redis.raw_set("pcall", pcall_)?;
            let source = Source::Script(digest);
            self.kept_chunk(Code::Script(body), source, env)?
                .call::<Value>(())
        })
    }

    /// Reads `code` as a library, within the limits: the functions it
    /// registers, and whether each never writes.
    pub(crate) fn register(&self, code: &[u8]) -> Result<Vec<Registered>, String> {
        let lua = &self.lua;
        hunger::watch(lua);
        self.left.set(Fuel::DEFAULT.get());
        let before = lua.used_memory();
        let registered = lua
            .set_memory_limit(before.saturating_add(self.limits.memory()))
            .and_then(|_unlimited| {
                random::begin(lua, 1);
                let empty = || lua.create_table();
                let env = self.open(empty()?, empty()?)?;
                let chunk = self.chunk(Code::Library(code), env.clone())?;
                let library: Function = lua.registry_value(&self.library)?;
                library.call::<(Vec<mlua::LuaString>, Vec<bool>)>((env, chunk))
            });
        let _limit = lua.set_memory_limit(0);
        let _starved = hunger::watched(lua);
        let (names, never) = registered.map_err(|error| match error {
            syntax @ mlua::Error::SyntaxError { .. } => {
                format!(
                    "ERR Error compiling function: {}",
                    crate::untraced(&syntax.to_string())
                )
            }
            other @ (mlua::Error::RuntimeError(_) | _) => crate::message(&other),
        })?;
        Ok(names
            .iter()
            .zip(never)
            .map(|(name, never)| {
                let writes = if never { Writes::Never } else { Writes::May };
                Registered::new(name.as_bytes().to_vec(), writes)
            })
            .collect())
    }

    /// A new environment of `keys` and `argv`.
    fn open(&self, keys: Table, argv: Table) -> mlua::Result<Table> {
        let open: Function = self.lua.registry_value(&self.open)?;
        open.call((keys, argv))
    }

    /// `code`, which `source` names, to run in `env`: compiled before
    /// when it was, else now.
    fn kept_chunk(&self, code: Code<'_>, source: Source, env: Table) -> mlua::Result<Function> {
        self.compiled.chunk(source, env, |env| {
            let before = self.lua.used_memory();
            let function = self.chunk(code, env)?;
            Ok((function, self.lua.used_memory().saturating_sub(before)))
        })
    }

    /// `code` compiled to run in `env`.
    fn chunk(&self, code: Code<'_>, env: Table) -> mlua::Result<Function> {
        let (text, name) = match code {
            Code::Script(body) => (body, "@user_script"),
            Code::Library(library) => (crate::function::code(library), "@user_function"),
        };
        self.lua
            .load(text)
            .set_name(name)
            .set_environment(env)
            .into_function()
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
/// opens each script's environment, and the one that runs a library.
fn seal(lua: &Lua) -> mlua::Result<(Function, Function)> {
    let globals = lua.globals();
    for name in UNSEEN {
        globals.raw_remove(name)?;
    }
    globals.set("redis", helpers(lua)?)?;
    crate::library::install(lua, &globals)?;
    random::install(lua, &globals.raw_get::<Table>("math")?)?;
    let libraries = lua.create_table()?;
    for name in LIBRARIES.into_iter().chain(crate::library::NAMES) {
        libraries.raw_set(name, globals.raw_get::<Table>(name)?)?;
        globals.raw_remove(name)?;
    }
    lua.load(SEAL)
        .set_name("=seal")
        .call::<(Function, Function)>((globals, libraries, STARVED))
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
