//! Commands that read sets, then write what they read: `SINTERSTORE`
//! and its kin, and `SMOVE`. The write is one script that runs only while
//! what the command read stands, as a transaction that watched it would;
//! when it does not, the command reads again.

use oleaph_client::Watched;
use oleaph_storage::Op;

use super::fetch::{Fetch, Miss, weighed};
use super::{script, whole};
use crate::command::Combine;
use crate::connection::plan;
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

/// `SINTERSTORE` and its kin: the sets `names` name, combined as
/// `combine` says and written to the set `destination` names, in
/// place of whatever it held. How many members it holds now.
pub(in crate::connection) async fn store<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    destination: &[u8],
    names: &[Vec<u8>],
    combine: Combine,
) -> Result<Reply, Refusal> {
    let watched: Vec<_> = names.iter().flat_map(|name| part::kinds(name)).collect();
    let before = fetch.held();
    for _ in 0..MOST_TRIES {
        fetch.back_to(before);
        let standing = fetch.watch(&watched).await?;
        let members = whole::combined(fetch, names, combine).await?;
        // The writes hold them again.
        fetch.add(weighed(members.iter().map(Vec::len)))?;
        let ops = plan::stored(destination, &members);
        if settle(fetch, ops, standing).await? == Settled::Ran {
            return Ok(Reply::count(members.len()));
        }
    }
    Err(Refusal::TryAgain)
}

/// `SMOVE`: `member` taken from the set `source` names and put in the
/// one `destination` names, 1 if it was in the first, 0 if not.
pub(in crate::connection) async fn moved<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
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
    let before = fetch.held();
    for _ in 0..MOST_TRIES {
        fetch.back_to(before);
        let standing = fetch.watch(&watched).await?;
        let mut values = fetch.get_all(&read).await?.into_iter();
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
        if settle(fetch, ops, standing).await? == Settled::Ran {
            return Ok(Reply::Integer(1));
        }
    }
    Err(Refusal::TryAgain)
}

/// Runs `ops` as one script while `watched` stands.
async fn settle<K: Keyspace>(
    fetch: &mut Fetch<'_, K>,
    ops: Vec<Op>,
    watched: Watched,
) -> Result<Settled, Refusal> {
    // Nobody asks what the keys held before.
    let ops = ops.into_iter().map(Op::whether);
    match fetch.run_watching(script(ops), watched).await {
        Ok(_) => Ok(Settled::Ran),
        Err(Miss::Failed(error)) if error.is_outdated() => Ok(Settled::Changed),
        Err(miss) => Err(miss.into()),
    }
}
