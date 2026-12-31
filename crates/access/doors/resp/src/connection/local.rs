//! Commands run where the keys are, one at a time, on a [`Session`]: as
//! a script written in another language runs them while a shard applies
//! it, each seeing what those before it wrote.

use std::cell::RefCell;
use std::fmt::Display;
use std::ops::Bound;
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_client::{Error, Indexed, Indexing, Page, Ranked, Ranking, Sorted, Watched};
use oleaph_doors::{Load, Store};
use oleaph_shard::ShardId;
use oleaph_storage::{
    Abort, Answer, Call, End, Failure, Holding, KeyValue, Quota, Script, Session, Span, Version,
    WriteBatch,
};
use parking_lot::Mutex;

use super::{Connection, Server};
use crate::command::{Access, Command};
use crate::refusal::Refusal;
use crate::reply::Reply;

/// The room for what a command finds, of which one that runs alone may hold
/// half: 64 MiB.
const ROOM: usize = 134_217_728;

/// The keys of a [`Session`], as the commands need them.
///
/// Each command reads and writes the session at once. Nothing else
/// writes the keys while it runs, so what a command watches always
/// stands. What only a gateway can do, as wait on lists or page through
/// the whole keyspace, fails.
pub struct Local<'session, 'held, H: ?Sized> {
    session: Mutex<&'session mut Session<'held, H>>,
    access: Access,
}

impl<H: ?Sized> std::fmt::Debug for Local<'_, '_, H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Local").finish_non_exhaustive()
    }
}

impl<'session, 'held, H> Local<'session, 'held, H>
where
    H: Holding + Send + ?Sized,
    H::Error: Display,
{
    /// The keys `session` runs on.
    pub const fn new(session: &'session mut Session<'held, H>) -> Self {
        Self::with_access(session, Access::Write)
    }

    /// The keys `session` runs on, which the commands may write only if
    /// `access` lets them: a command that writes where it may not fails
    /// ([`Refusal::ReadOnlyScript`]), and writes nothing.
    pub const fn with_access(session: &'session mut Session<'held, H>, access: Access) -> Self {
        Self {
            session: Mutex::new(session),
            access,
        }
    }

    /// Runs `command` on the session: its reply. Its writes count once it
    /// replies well, and a refused command writes nothing. A command that
    /// only a gateway runs is refused ([`Refusal::NotFromScript`]).
    pub fn command(&self, command: Command) -> Reply {
        if let Err(refusal) = super::scripted(&command) {
            return refusal.into();
        }
        let server = Server::default();
        // What a command finds is bounded alike on every replica, whatever
        // each has left.
        let load = Load::within(&Store::of(ROOM), None);
        let mut connection = Connection::new(self, &server, 0).counted_by(&load);
        let reply = connection.run(command).now_or_never().map_or_else(
            || Reply::from(Refusal::Store(unlocal("a command that waits"))),
            |(reply, _after)| reply,
        );
        if self.access == Access::Read {
            let mut session = self.session.lock();
            if session.has_written() {
                // It wrote nothing before, so forgetting forgets this alone.
                session.forget();
                drop(session);
                return Refusal::ReadOnlyScript.into();
            }
        }
        reply
    }

    /// Runs `read` on the session, locked.
    fn with<T>(
        &self,
        read: impl FnOnce(&mut Session<'held, H>) -> Result<T, H::Error>,
    ) -> Result<T, Error> {
        let mut session = self.session.lock();
        read(&mut session).map_err(|error| Error::Failed(error.to_string()))
    }

    /// The same, where what `read` finds may not fit.
    fn fits<T>(
        &self,
        read: impl FnOnce(&mut Session<'held, H>) -> Result<Result<T, Failure>, H::Error>,
    ) -> Result<T, Error> {
        self.with(read)?
            .map_err(|failure| Error::Refused(Abort::Failed(failure)))
    }
}

/// That a read comes to `bytes`, more than its quota.
const fn too_much(bytes: u64) -> Error {
    Error::Refused(Abort::Failed(Failure::TooMuch(bytes)))
}

/// What only a gateway can do, refused where the keys are.
fn unlocal(what: &str) -> Error {
    Error::Failed(format!("{what} cannot run where the keys are"))
}

impl<H> crate::keyspace::Keyspace for Local<'_, '_, H>
where
    H: Holding + Send + ?Sized,
    H::Error: Display,
{
    async fn get_all(&self, keys: &[Vec<u8>], quota: Quota) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.fits(|session| session.values_within(keys, quota))
    }

    async fn write(&self, batch: WriteBatch) -> Result<(), Error> {
        self.session.lock().write(batch);
        Ok(())
    }

    async fn run(&self, script: Script, quota: Quota) -> Result<Vec<Answer>, Error> {
        self.fits(|session| session.run_within(script.ops(), quota))
    }

    async fn call(&self, _call: Call) -> Result<Vec<u8>, Error> {
        Err(unlocal("a script within a script"))
    }

    async fn run_watching(
        &self,
        script: Script,
        _watched: Watched,
        quota: Quota,
    ) -> Result<Vec<Answer>, Error> {
        self.run(script, quota).await
    }

    async fn watch(&self, keys: &[Vec<u8>], _quota: Quota) -> Result<Watched, Error> {
        Ok(Watched::new(
            ShardId::FIRST,
            Version::new(0),
            keys.iter().cloned(),
        ))
    }

    async fn blocked(&self, _keys: &[Vec<u8>], _within: Duration) -> Result<(), Error> {
        Err(unlocal("a blocking pop"))
    }

    async fn page(&self, _start: &[u8]) -> Result<Page, Error> {
        Err(unlocal("a read of every key"))
    }

    async fn range(&self, span: &Span, quota: Quota) -> Result<Vec<KeyValue>, Error> {
        let end = match span.end() {
            End::Before(end) => Bound::Excluded(end.as_slice()),
            End::Unbounded | _ => Bound::Unbounded,
        };
        self.fits(|session| session.entries_within((Bound::Included(span.start()), end), quota))
    }

    async fn rank(&self, ranking: &Ranking, quota: Quota) -> Result<Ranked, Error> {
        let ranking = ranking.clone().within(quota);
        let ranked = self.with(|session| ranking.read(&Read::new(session)))?;
        if let Ranked::TooMuch(bytes) = ranked {
            return Err(too_much(bytes));
        }
        Ok(ranked)
    }

    async fn index(&self, indexing: &Indexing, quota: Quota) -> Result<Indexed, Error> {
        let indexing = indexing.clone().within(quota);
        let indexed = self.with(|session| indexing.read(&Read::new(session)))?;
        if let Indexed::TooMuch(bytes) = indexed {
            return Err(too_much(bytes));
        }
        Ok(indexed)
    }

    fn shard(&self, _key: &[u8]) -> Option<ShardId> {
        None
    }

    /// The moment the shard applies the script at: the stamp of its
    /// leader, which every replica reads alike.
    fn time(&self) -> Duration {
        Duration::from_nanos(self.session.lock().now().nanos())
    }
}

/// A session read as a sorted set or a list is read.
struct Read<'session, 'held, H: ?Sized> {
    session: RefCell<&'session mut Session<'held, H>>,
}

impl<'session, 'held, H: ?Sized> Read<'session, 'held, H> {
    const fn new(session: &'session mut Session<'held, H>) -> Self {
        Self {
            session: RefCell::new(session),
        }
    }
}

/// From `start` to before `end`, or nothing when `end` comes first.
fn between<'a>(start: &'a [u8], end: &'a [u8]) -> (Bound<&'a [u8]>, Bound<&'a [u8]>) {
    (Bound::Included(start), Bound::Excluded(end.max(start)))
}

impl<H: Holding + ?Sized> Sorted for Read<'_, '_, H> {
    type Error = H::Error;

    fn value(&self, key: &[u8]) -> Result<Option<Vec<u8>>, H::Error> {
        self.session.borrow_mut().value(key)
    }

    fn count(&self, start: &[u8], end: &[u8]) -> Result<u64, H::Error> {
        let (start, end) = between(start, end);
        self.session.borrow_mut().count(start, end)
    }

    fn keys(
        &self,
        start: &[u8],
        end: &[u8],
        skip: u64,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, H::Error> {
        let (start, end) = between(start, end);
        self.session.borrow_mut().keys(start, end, skip, take)
    }
}

#[cfg(test)]
mod tests;
