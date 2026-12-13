//! Lua scripts for OleaphDB's Redis entry point, as `EVAL` runs them.
//!
//! A shard runs a script as it applies the call that names it, on every
//! replica, in the order of its log ([`oleaph_storage::Command::Call`]).
//! So every replica must come to the same: the script sees Lua 5.1 with
//! its base, `string`, `table` and `math` libraries, without what reads
//! files, clocks or the process (`os`, `io`, `debug`, `dofile`, `load*`,
//! `print`, `collectgarbage`), and `math.random` draws from a generator
//! seeded by the call. It runs at most so many instructions
//! and holds at most so much memory ([`Limits`]).
//!
//! It sees `KEYS` and `ARGV`, and `redis.call` and `redis.pcall`, which
//! run a Redis command on the keys as the commands before left them
//! ([`oleaph_resp::Local`]), `redis.error_reply`, `redis.status_reply`
//! and `redis.sha1hex`. Values cross as Redis converts them.

mod convert;
mod random;
mod sha1;

use std::cell::Cell;

use mlua::{Function, HookTriggers, Lua, LuaOptions, StdLib, Table, Value, Variadic, VmState};
use oleaph_resp::{Local, Protocol, Refusal, Reply, frame::Request};
use oleaph_storage::{Call, Calling, Interpret, Interpreted};

pub use self::sha1::digest;

/// How much a script may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    instructions: u64,
    memory: usize,
}

impl Limits {
    /// At most `instructions` Lua instructions, counted a thousand at a
    /// time, and `memory` bytes.
    #[must_use]
    pub const fn new(instructions: u64, memory: usize) -> Self {
        Self {
            instructions,
            memory,
        }
    }
}

impl Default for Limits {
    /// Ten million instructions and 64 MiB.
    fn default() -> Self {
        Self::new(10_000_000, 64 << 20)
    }
}

/// How many instructions run between counts.
const STRIDE: u32 = 1_000;

/// Runs scripts in Lua 5.1, each in a state of its own.
#[derive(Debug, Clone, Copy, Default)]
pub struct Lua51 {
    limits: Limits,
}

impl Lua51 {
    /// Runs scripts within `limits`.
    #[must_use]
    pub const fn new(limits: Limits) -> Self {
        Self { limits }
    }

    /// Runs `body` as `call` names it, on `local`: its reply, or the
    /// error it ended with.
    fn run(
        &self,
        body: &[u8],
        call: &Call,
        local: &Local<'_, '_, impl HoldingBound + ?Sized>,
        now: u64,
    ) -> Result<Reply, Reply> {
        let lua = sandbox(self.limits).map_err(|error| failed(&error))?;
        random::install(&lua, random::seed(call, now)).map_err(|error| failed(&error))?;
        lua.scope(|scope| {
            let globals = lua.globals();
            globals.set("KEYS", strings(&lua, call.keys())?)?;
            globals.set("ARGV", strings(&lua, call.args())?)?;
            let redis: Table = globals.get("redis")?;
            redis.set(
                "call",
                scope.create_function(|state, args: Variadic<Value>| {
                    raised(state, command(local, &args)?)
                })?,
            )?;
            redis.set(
                "pcall",
                scope.create_function(|state, args: Variadic<Value>| {
                    convert::to_lua(state, command(local, &args)?)
                })?,
            )?;
            let chunk: Function = lua
                .load(body)
                .set_name(format!("@user_script:{}", call.digest().hex()))
                .into_function()?;
            chunk.call::<Value>(())
        })
        .map(|value| convert::from_lua(&value))
        .map_err(|error| failed(&error))
    }
}

/// `words` as a Lua sequence of strings.
fn strings(lua: &Lua, words: &[Vec<u8>]) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(words.len(), 0)?;
    for word in words {
        table.raw_push(lua.create_string(word)?)?;
    }
    Ok(table)
}

/// `reply` as `redis.call` gives it: a refusal raised as an error.
fn raised(lua: &Lua, reply: Reply) -> mlua::Result<Value> {
    if let Reply::Refused(refusal) = reply {
        return Err(mlua::Error::RuntimeError(refusal.to_string()));
    }
    convert::to_lua(lua, reply)
}

/// The bounds a holding a script runs on meets.
pub trait HoldingBound: oleaph_storage::Holding<Error = oleaph_storage::Unread> + Send {}

impl<H: oleaph_storage::Holding<Error = oleaph_storage::Unread> + Send + ?Sized> HoldingBound
    for H
{
}

impl Interpret for Lua51 {
    fn interpret(&self, body: &[u8], call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let now = session.now().millis();
        let local = Local::new(session);
        let mut out = Vec::new();
        match self.run(body, call, &local, now) {
            Ok(reply) => {
                reply.encode(Protocol::Resp3, &mut out);
                Interpreted::Replied(out)
            }
            Err(reply) => {
                reply.encode(Protocol::Resp3, &mut out);
                Interpreted::Failed(out)
            }
        }
    }
}

/// A state with only what a script may use, within `limits`.
fn sandbox(limits: Limits) -> mlua::Result<Lua> {
    let lua = Lua::new_with(
        StdLib::TABLE | StdLib::STRING | StdLib::MATH,
        LuaOptions::default(),
    )?;
    let _before = lua.set_memory_limit(limits.memory)?;
    let left = Cell::new(limits.instructions);
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(STRIDE),
        move |_lua, _debug| {
            let now = left.get().saturating_sub(u64::from(STRIDE));
            left.set(now);
            if now == 0 {
                return Err(mlua::Error::RuntimeError(
                    "ERR script ran past its instruction limit".to_owned(),
                ));
            }
            Ok(VmState::Continue)
        },
    )?;
    let globals = lua.globals();
    for name in [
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
    ] {
        globals.raw_remove(name)?;
    }
    let redis = lua.create_table()?;
    redis.set(
        "error_reply",
        lua.create_function(|lua, message: mlua::LuaString| {
            let table = lua.create_table()?;
            table.set("err", message)?;
            Ok(table)
        })?,
    )?;
    redis.set(
        "status_reply",
        lua.create_function(|lua, message: mlua::LuaString| {
            let table = lua.create_table()?;
            table.set("ok", message)?;
            Ok(table)
        })?,
    )?;
    redis.set(
        "sha1hex",
        lua.create_function(|_, text: mlua::LuaString| Ok(digest(&text.as_bytes()).hex()))?,
    )?;
    redis.set(
        "log",
        lua.create_function(|_, _args: Variadic<Value>| Ok(()))?,
    )?;
    globals.set("redis", redis)?;
    Ok(lua)
}

/// Runs the command `args` name on `local`: its reply, a refusal among
/// them.
fn command(
    local: &Local<'_, '_, impl HoldingBound + ?Sized>,
    args: &[Value],
) -> mlua::Result<Reply> {
    let mut words = Vec::with_capacity(args.len());
    for arg in args {
        words.push(match arg {
            Value::String(text) => text.as_bytes().to_vec(),
            Value::Integer(number) => number.to_string().into_bytes(),
            Value::Number(number) => convert::number_text(*number).into_bytes(),
            Value::Nil
            | Value::Boolean(_)
            | Value::LightUserData(_)
            | Value::Table(_)
            | Value::Function(_)
            | Value::Thread(_)
            | Value::UserData(_)
            | Value::Error(_)
            | Value::Other(..) => {
                return Err(mlua::Error::RuntimeError(
                    "ERR Lua redis lib command arguments must be strings or integers".to_owned(),
                ));
            }
        });
    }
    if words.is_empty() {
        return Err(mlua::Error::RuntimeError(
            "ERR Please specify at least one argument for this redis lib call".to_owned(),
        ));
    }
    Ok(match oleaph_resp::read(Request::new(words)) {
        Ok(command) => local.call(command),
        Err(refusal) => Reply::Refused(refusal),
    })
}

/// The error reply a failed script ends with.
fn failed(error: &mlua::Error) -> Reply {
    Reply::Refused(Refusal::Scripted(message(error)))
}

/// What `error` says, its code first.
fn message(error: &mlua::Error) -> String {
    let message = match error {
        mlua::Error::RuntimeError(message) => message.clone(),
        mlua::Error::CallbackError { cause, .. } => return message(cause),
        mlua::Error::MemoryError(_) => "ERR script ran past its memory limit".to_owned(),
        other @ (mlua::Error::SyntaxError { .. } | _) => {
            format!("ERR Error running script: {other}")
        }
    };
    if message.starts_with(char::is_uppercase) && message.contains(' ') {
        message
    } else {
        format!("ERR {message}")
    }
}

#[cfg(test)]
mod tests;
