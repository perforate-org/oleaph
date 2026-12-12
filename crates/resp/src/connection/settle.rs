//! Commands that read sets, then write what they read: `SINTERSTORE`
//! and its kin, and `SMOVE`. The write is one script that runs only while
//! what the command read stands, as a transaction that watched it would;
//! when it does not, the command reads again.

use oleaph_client::Error;
use oleaph_storage::{Abort, Op, Script, Version, Watch};

use super::Connection;
use super::plan;
use crate::command::Combine;
use crate::keyspace::Keyspace;
use crate::part::{self, KINDS, Kind};
use crate::refusal::Refusal;
use crate::reply::Reply;

/// How many times a command reads and writes before it gives up, the
/// keys having changed under it each time.
const MOST_TRIES: usize = 16;

/// How a write that watched what its command read came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settled {
    /// It ran.
    Ran,
    /// What was read changed first: nothing was written.
    Changed,
}

impl<K: Keyspace> Connection<'_, K> {
    /// `SINTERSTORE` and its kin: the sets `names` name, combined as
    /// `combine` says and written to the set `destination` names, in
    /// place of whatever it held. How many members it holds now.
    pub(super) async fn store(
        &self,
        destination: &[u8],
        names: &[Vec<u8>],
        combine: Combine,
    ) -> Result<Reply, Refusal> {
        let watched: Vec<_> = names.iter().flat_map(|name| part::kinds(name)).collect();
        for _ in 0..MOST_TRIES {
            let at = self.watch(&watched).await?;
            let mut sets = Vec::with_capacity(names.len());
            for name in names {
                let members = self.members(name, Kind::Set).await?;
                sets.push(members.into_iter().map(|(member, _)| member).collect());
            }
            let members = plan::combined(combine, sets);
            let ops = plan::stored(destination, &members);
            if self.settle(ops, at, &watched).await? == Settled::Ran {
                return Ok(Reply::count(members.len()));
            }
        }
        Err(Refusal::TryAgain)
    }

    /// `SMOVE`: `member` taken from the set `source` names and put in the
    /// one `destination` names, 1 if it was in the first, 0 if not.
    pub(super) async fn moved(
        &self,
        source: &[u8],
        destination: &[u8],
        member: &[u8],
    ) -> Result<Reply, Refusal> {
        let watched: Vec<_> = part::kinds(source)
            .into_iter()
            .chain(part::kinds(destination))
            .collect();
        let read: Vec<_> = watched
            .iter()
            .cloned()
            .chain([part::set(source).member(member).key().to_vec()])
            .collect();
        for _ in 0..MOST_TRIES {
            let at = self.watch(&watched).await?;
            let mut values = match self.keyspace.get_all(&read).await {
                Err(Error::Scattered) => return Err(Refusal::CrossSlot),
                other => other?,
            }
            .into_iter();
            let sources: Vec<_> = values.by_ref().take(KINDS).collect();
            let destinations: Vec<_> = values.by_ref().take(KINDS).collect();
            let wrong =
                |kinds: &[Option<Vec<u8>>]| Kind::held(kinds).is_some_and(|kind| kind != Kind::Set);
            if wrong(&sources) || wrong(&destinations) {
                return Err(Refusal::WrongType);
            }
            // A member left behind by a set that is gone is in none.
            let here = Kind::Set.of(sources).is_some() && values.next().flatten().is_some();
            if !here {
                return Ok(Reply::Integer(0));
            }
            if source == destination {
                return Ok(Reply::Integer(1));
            }
            let ops = plan::moving(source, destination, member);
            if self.settle(ops, at, &watched).await? == Settled::Ran {
                return Ok(Reply::Integer(1));
            }
        }
        Err(Refusal::TryAgain)
    }

    /// The version `keys` are watched at, to run a script that watches
    /// them.
    pub(super) async fn watch(&self, keys: &[Vec<u8>]) -> Result<Version, Refusal> {
        match self.keyspace.watch(keys).await {
            Ok(at) => Ok(at),
            Err(Error::Scattered) => Err(Refusal::CrossSlot),
            Err(error) => Err(error.into()),
        }
    }

    /// Runs `ops` as one script that watches `keys` as read at `at`.
    async fn settle(
        &self,
        ops: Vec<Op>,
        at: Version,
        keys: &[Vec<u8>],
    ) -> Result<Settled, Refusal> {
        let script = ops
            .into_iter()
            .fold(Script::new(), Script::then)
            .watching(Watch::new(at, keys.iter().cloned()));
        match self.keyspace.run(script).await {
            Ok(_) => Ok(Settled::Ran),
            Err(Error::Refused(Abort::Watched(_))) => Ok(Settled::Changed),
            Err(Error::Scattered) => Err(Refusal::CrossSlot),
            Err(error) => Err(error.into()),
        }
    }
}
