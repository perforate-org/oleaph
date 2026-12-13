//! `FUNCTION` and `FCALL`: libraries of Lua functions, kept by the
//! namespace itself.
//!
//! Every library of a namespace lies in one key that belongs to no name,
//! [`LIBRARIES`], as a count and each [`Library`] in turn, so a load,
//! which checks that no other library registers its functions, reads
//! and writes the libraries as one. The libraries live as long as the
//! namespace's keys do: through restarts, splits and new replicas.
//!
//! A call of a function is a call of its library's code, named by its
//! digest, as `EVALSHA` calls a script, which runs the function of its
//! name on every replica. The server keeps the libraries it read for a
//! moment, [`FRESH`], so most calls read none: a library another server
//! loads, replaces or deletes is seen here at most that long after, or
//! at once when a call names a function this server does not know.
//! (Redis Cluster loads a library on one node alone.)

use std::time::{Duration, Instant};

use oleaph_storage::group::{self, Slot};
use oleaph_storage::{
    Abort, Call, Digest, Library, Registered, Script, Unregistered, Watch, When, Writes,
};
use parking_lot::Mutex;

use super::call;
use crate::command::{Access, Function, Kept, Listed};
use crate::keyspace::Keyspace;
use crate::refusal::Refusal;
use crate::reply::Reply;

/// How long a server calls functions by the libraries it read, before
/// it reads them again.
const FRESH: Duration = Duration::from_secs(1);

/// How many times a load or a delete reads the libraries again when
/// another server changed them meanwhile, before it gives up.
const TRIES: usize = 16;

/// The key that holds every library of a namespace.
fn libraries_key() -> Vec<u8> {
    group::reserved(Slot::of(b"functions"), b"libraries")
}

/// The libraries a server read last, and when.
#[derive(Debug, Default)]
pub(super) struct Libraries(Mutex<Option<(Instant, Vec<Library>)>>);

impl Libraries {
    /// Runs `function` on `keyspace`, once `routed` finds the keys of a
    /// call's names on one shard.
    pub(super) async fn run(
        &self,
        keyspace: &impl Keyspace,
        function: Function,
        routed: impl Fn(&[Vec<u8>]) -> Result<(), Refusal>,
    ) -> Result<Reply, Refusal> {
        match function {
            Function::Call {
                name,
                keys,
                args,
                access,
            } => {
                routed(&keys)?;
                let library = self.of(keyspace, &name).await?;
                let writes = library.function(&name).map(Registered::writes);
                if access == Access::Read && writes != Some(Writes::Never) {
                    return Err(Refusal::WritingFunction);
                }
                let code = library.code().into();
                // A function that says it never writes runs as one that
                // must not, as `FCALL_RO` runs it.
                let runs = match writes {
                    Some(Writes::Never) => Access::Read,
                    Some(Writes::May | _) | None => Access::Write,
                };
                let made =
                    Call::function(Digest::of(library.code()), name, keys, args).with_access(runs);
                call(keyspace, made, Some(code)).await
            }
            Function::Load { code, kept } => {
                let library = match oleaph_storage::register(&code) {
                    Ok(library) => library,
                    Err(Unregistered::Refused(message)) => {
                        return Err(Refusal::Scripted(message));
                    }
                    Err(Unregistered::Uninterpreted | _) => return Err(Refusal::NoLua),
                };
                let name = library.name().to_vec();
                self.change(keyspace, |libraries| load(libraries, library.clone(), kept))
                    .await?;
                Ok(Reply::Bulk(name))
            }
            Function::Delete(name) => {
                self.change(keyspace, |libraries| delete(libraries, &name))
                    .await?;
                Ok(Reply::OK)
            }
            Function::List { matching, code } => {
                let libraries = self.read(keyspace).await?;
                Ok(Reply::Array(
                    libraries
                        .iter()
                        .filter(|library| {
                            matching
                                .as_ref()
                                .is_none_or(|pattern| pattern.matches(library.name()))
                        })
                        .map(|library| listed(library, code))
                        .collect(),
                ))
            }
            Function::Flush => {
                self.change(keyspace, |libraries| {
                    libraries.clear();
                    Ok(())
                })
                .await?;
                Ok(Reply::OK)
            }
        }
    }

    /// The library that registers the function `name`, as this server
    /// read the libraries less than [`FRESH`] ago, or as it reads them
    /// now.
    async fn of(&self, keyspace: &impl Keyspace, name: &[u8]) -> Result<Library, Refusal> {
        let registers = |libraries: &[Library]| {
            libraries
                .iter()
                .find(|library| library.function(name).is_some())
                .cloned()
        };
        if let Some((read, libraries)) = &*self.0.lock()
            && read.elapsed() < FRESH
            && let Some(library) = registers(libraries)
        {
            return Ok(library);
        }
        registers(&self.read(keyspace).await?).ok_or(Refusal::NoFunction)
    }

    /// The libraries as `keyspace` holds them now, which the server then
    /// keeps.
    async fn read(&self, keyspace: &impl Keyspace) -> Result<Vec<Library>, Refusal> {
        let held = keyspace.get(&libraries_key()).await?;
        let libraries = decode(held.as_deref())?;
        *self.0.lock() = Some((Instant::now(), libraries.clone()));
        Ok(libraries)
    }

    /// Changes the libraries as `change` says, as one with reading them.
    async fn change(
        &self,
        keyspace: &impl Keyspace,
        mut change: impl FnMut(&mut Vec<Library>) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let key = libraries_key();
        for _ in 0..TRIES {
            let at = keyspace.watch(std::slice::from_ref(&key)).await?;
            let mut libraries = decode(keyspace.get(&key).await?.as_deref())?;
            change(&mut libraries)?;
            let script = Script::new()
                .put(key.clone(), encode(&libraries)?, When::Always)
                .watching(Watch::new(at, [key.clone()]));
            match keyspace.run(script).await {
                Ok(_) => {
                    *self.0.lock() = Some((Instant::now(), libraries));
                    return Ok(());
                }
                Err(oleaph_client::Error::Refused(Abort::Watched(_))) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(Refusal::TryAgain)
    }
}

/// Adds `library` to `libraries`, in place of one of its name when
/// `kept` lets it.
fn load(libraries: &mut Vec<Library>, library: Library, kept: Kept) -> Result<(), Refusal> {
    let same = libraries
        .iter()
        .position(|other| other.name() == library.name());
    if same.is_some() && kept == Kept::Stays {
        return Err(Refusal::LibraryExists(
            String::from_utf8_lossy(library.name()).into_owned(),
        ));
    }
    let taken = library.functions().iter().find(|function| {
        libraries.iter().any(|other| {
            other.name() != library.name() && other.function(function.name()).is_some()
        })
    });
    if let Some(function) = taken {
        return Err(Refusal::FunctionExists(
            String::from_utf8_lossy(function.name()).into_owned(),
        ));
    }
    libraries.retain(|other| other.name() != library.name());
    libraries.push(library);
    Ok(())
}

/// Takes the library `name` from `libraries`.
fn delete(libraries: &mut Vec<Library>, name: &[u8]) -> Result<(), Refusal> {
    let at = libraries
        .iter()
        .position(|library| library.name() == name)
        .ok_or(Refusal::NoLibrary)?;
    let _deleted = libraries.remove(at);
    Ok(())
}

/// `library` as `FUNCTION LIST` answers it.
fn listed(library: &Library, code: Listed) -> Reply {
    let text = |text: &str| Reply::Bulk(text.as_bytes().to_vec());
    let functions = library
        .functions()
        .iter()
        .map(|function| {
            let flags = match function.writes() {
                Writes::Never => vec![text("no-writes")],
                Writes::May | _ => Vec::new(),
            };
            Reply::Map(vec![
                (text("name"), Reply::Bulk(function.name().to_vec())),
                (text("description"), Reply::Nil),
                (text("flags"), Reply::Array(flags)),
            ])
        })
        .collect();
    let mut pairs = vec![
        (text("library_name"), Reply::Bulk(library.name().to_vec())),
        (text("engine"), text("LUA")),
        (text("functions"), Reply::Array(functions)),
    ];
    if code == Listed::WithCode {
        pairs.push((text("library_code"), Reply::Bulk(library.code().to_vec())));
    }
    Reply::Map(pairs)
}

/// The libraries `held` lays out, none when it is none.
fn decode(held: Option<&[u8]>) -> Result<Vec<Library>, Refusal> {
    held.map_or_else(
        || Ok(Vec::new()),
        |held| Library::decode_all(held).map_err(|_| super::super::unexpected(None)),
    )
}

/// `libraries` laid out as [`decode`] reads them.
fn encode(libraries: &[Library]) -> Result<Vec<u8>, Refusal> {
    Library::encode_all(libraries)
        .map_err(|error| Refusal::Store(oleaph_client::Error::Failed(error.to_string())))
}

#[cfg(test)]
mod tests;
