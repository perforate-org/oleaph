//! Lua scripts for OleaphDB's Redis entry point, as `EVAL` runs them.
//!
//! A shard runs a script as it applies the call that names it, on every
//! replica, in the order of its log ([`oleaph_storage::Command::Call`]).
//! So every replica must come to the same: the script sees Lua 5.1 with
//! its base, `string`, `table` and `math` libraries, and Redis's `bit`,
//! `cjson` and `cmsgpack`, without what reads
//! files, clocks or the process (`os`, `io`, `debug`, `dofile`, `load*`,
//! `print`, `collectgarbage`), and `math.random` draws from a generator
//! seeded by the call. It runs at most so many instructions and
//! allocates at most so much memory, collected or not ([`Limits`]); a
//! refused allocation ends it, uncaught by `pcall`.
//!
//! It sees `KEYS` and `ARGV`, and `redis.call` and `redis.pcall`, which
//! run a Redis command on the keys as the commands before left them
//! ([`oleaph_resp::Local`]), `redis.error_reply`, `redis.status_reply`
//! and `redis.sha1hex`. Values cross as Redis converts them.

mod convert;
mod function;
mod ground;
mod hunger;
mod library;
mod random;

use std::cell::RefCell;

use mlua::{Lua, Value};
use oleaph_resp::{Local, Protocol, Refusal, Reply, frame::Request};
use oleaph_storage::{Body, Call, Calling, Interpret, Interpreted, Library};

use ground::{Ground, Task};

/// How much a script may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    instructions: u64,
    memory: usize,
}

impl Limits {
    /// At most `instructions` Lua instructions, counted a thousand at a
    /// time, and `memory` bytes allocated, collected or not.
    #[must_use]
    pub const fn new(instructions: u64, memory: usize) -> Self {
        Self {
            instructions,
            memory,
        }
    }

    /// How many instructions a script may run.
    const fn instructions(self) -> u64 {
        self.instructions
    }

    /// How many bytes a script may allocate.
    const fn memory(self) -> usize {
        self.memory
    }
}

impl Default for Limits {
    /// Ten million instructions and 64 MiB.
    fn default() -> Self {
        Self::new(10_000_000, 64 << 20)
    }
}

/// Runs scripts in Lua 5.1, in a state each thread keeps.
///
/// Each script runs in an environment of its own, so that what one
/// leaves no other sees, and every replica comes to what a state opened
/// for the script alone would.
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

    /// Runs `body` as `call` names it, on `session`: its reply, or the
    /// error it ended with. It runs in the state this thread keeps, and
    /// again in a new one, its writes forgotten, when the kept one's
    /// run may not stand for a new one's.
    fn run(
        &self,
        body: Body<'_>,
        call: &Call,
        session: &mut Calling<'_, '_>,
    ) -> Result<Reply, Reply> {
        let now = session.now().millis();
        let kept = KEPT.with(|kept| {
            let mut kept = kept.borrow_mut();
            if kept
                .as_ref()
                .is_none_or(|ground| ground.limits() != self.limits)
            {
                *kept = Ground::new(self.limits).ok();
            }
            let ground = kept.as_ref()?;
            let run = ground.run(
                Task::new(body, call, now),
                &Local::with_access(session, call.access()),
            );
            run.settles(self.limits).then(|| run.into_reply())
        });
        if let Some(reply) = kept {
            return reply;
        }
        session.forget();
        let ground = Ground::new(self.limits).map_err(|error| failed(&error))?;
        ground
            .run(
                Task::new(body, call, now),
                &Local::with_access(session, call.access()),
            )
            .into_reply()
    }
}

thread_local! {
    /// The state this thread runs scripts in.
    static KEPT: RefCell<Option<Ground>> = const { RefCell::new(None) };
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
    fn interpret(&self, body: Body<'_>, call: &Call, session: &mut Calling<'_, '_>) -> Interpreted {
        let mut out = Vec::new();
        match self.run(body, call, session) {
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

    fn register(&self, code: &[u8]) -> Result<Library, String> {
        let name = function::name(code)?;
        let ground = Ground::new(self.limits).map_err(|error| message(&error))?;
        Ok(Library::new(name, code.to_vec(), ground.register(code)?))
    }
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
            Value::Integer(number) => convert::integer_text(*number).into_bytes(),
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
        Ok(command) => local.command(command),
        Err(refusal) => Reply::Refused(refusal),
    })
}

/// The error reply a failed script ends with.
fn failed(error: &mlua::Error) -> Reply {
    Reply::Refused(Refusal::Scripted(message(error)))
}

/// `message` without the traceback Lua gives it.
fn untraced(message: &str) -> &str {
    message
        .split_once("\nstack traceback:")
        .map_or(message, |(message, _traceback)| message)
}

/// What `error` says, its code first.
fn message(error: &mlua::Error) -> String {
    if hunger::starved(error) {
        return "ERR script ran past its memory limit".to_owned();
    }
    let message = match error {
        mlua::Error::RuntimeError(message) => untraced(message).to_owned(),
        mlua::Error::CallbackError { cause, .. } => return message(cause),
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
