//! Calls of apps across Byzantine fault tolerant shards: run ahead by the
//! members of one of them, and prepared by each shard from what the call
//! read ([`Claim`]).

use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::{
    Abort, Ahead, Claim, Command, Deadline, Digest, Interpreted, Kept, Missing, Primary, Scout,
    Span, Version,
};

use super::{Across, Coordinator, Ending, MOST_RUNS, Outgoing, Transacted, lock_ttl};
use crate::remote::{Call, Rehearsal, Rehearse, Rehearsed, Reply};
use crate::shards::{Error, Shards};

/// Runs `call`, of an app of `namespace`, in a transaction of its own
/// across the shards its keys lie on: what it replied and how the
/// transaction came out, or why the call could not run.
///
/// On crash fault tolerant shards it runs here, with the version of the
/// app `kept` finds; on others, at their members.
pub(crate) async fn run<S: Shards>(
    coordinator: Coordinator<'_, S>,
    namespace: NamespaceId,
    call: &oleaph_storage::Call,
    kept: impl FnOnce() -> Result<Kept, Error>,
) -> Result<Result<(Interpreted, Ending), Abort>, Error> {
    let mut txn = coordinator.begin(namespace);
    if coordinator.shards.assurance(namespace) == Some(Assurance::Cft) {
        let ran = txn.run_in(namespace, call, &kept()?).await?;
        return Ok(match ran {
            Ok(reply) => Ok((reply, txn.settle().await)),
            Err(abort) => Err(abort),
        });
    }
    let now = coordinator.shards.now();
    let rehearsal = match rehearse(&mut txn, (namespace, call), now).await? {
        Ok(rehearsal) => rehearsal,
        Err(abort) => return Ok(Err(abort)),
    };
    let written = rehearsal.written().first().cloned();
    let (digest, reply, read) = rehearsal.into_parts();
    let ran = (digest, now);
    let ending = claim(txn, (namespace, call.clone()), ran, read, written).await;
    Ok(Ok((reply, ending)))
}

/// Has the shard that holds the first key of `call`, of `namespace`,
/// run it ahead at `now`, reading what it lacks of the others.
async fn rehearse<S: Shards>(
    txn: &mut Across<'_, S>,
    (namespace, call): (NamespaceId, &oleaph_storage::Call),
    now: Deadline,
) -> Result<Result<Rehearsal, Abort>, Error> {
    let home = txn.part(namespace, &call.home()).await?;
    let (id, at) = (home.shard.id(), home.draft.read_at());
    let mut read = Scout::default();
    for _ in 0..MOST_RUNS {
        let asked = Rehearse::new((at, now), call.clone(), read.clone())
            .ok_or_else(|| Error::Failed("the call is no app's".to_owned()))?;
        let asked = Call::Rehearse(Box::new(asked));
        let rehearsed = match txn.coordinator.shards.call(id, asked).await {
            Some(Reply::Rehearsed(rehearsed)) => *rehearsed,
            Some(Reply::Applied(oleaph_storage::Outcome::Aborted(abort))) => {
                return Ok(Err(abort));
            }
            Some(other) => return Err(Error::of(other)),
            None => return Err(Error::Unanswered),
        };
        match rehearsed {
            Rehearsed::Lacks(missing) => supply(txn, namespace, (&mut read, missing)).await?,
            Rehearsed::Ran(rehearsal) => {
                touch(txn, namespace, rehearsal.written()).await?;
                return Ok(Ok(rehearsal));
            }
        }
    }
    Err(too_many())
}

/// Starts a part on each shard that holds one of `keys` of `namespace`.
async fn touch<S: Shards>(
    txn: &mut Across<'_, S>,
    namespace: NamespaceId,
    keys: &[Vec<u8>],
) -> Result<(), Error> {
    for key in keys {
        let _part = txn.part(namespace, key).await?;
    }
    Ok(())
}

/// Reads `missing` of `namespace` for a call that runs on `read`.
pub(super) async fn supply<S: Shards>(
    txn: &mut Across<'_, S>,
    namespace: NamespaceId,
    (read, missing): (&mut Scout, Missing),
) -> Result<(), Error> {
    match missing {
        Missing::Key(key) => {
            let value = txn.get_in(namespace, &key).await?;
            read.read(key, value);
        }
        Missing::Span(span) => {
            let entries = txn.scan_in(namespace, &span).await?;
            read.scanned(&span, entries);
        }
    }
    Ok(())
}

/// Commits the transaction as `call`, which ran as `ran` says on
/// `read`, and wrote `written` first, if anything: every shard it
/// touched finds its own part.
async fn claim<S: Shards>(
    txn: Across<'_, S>,
    call: (NamespaceId, oleaph_storage::Call),
    ran: (Digest, Deadline),
    read: Scout,
    written: Option<Vec<u8>>,
) -> Ending {
    let Across {
        coordinator, parts, ..
    } = txn;
    let namespace = call.0;
    let mut touched: Vec<Touched> = parts.into_iter().collect();
    touched.sort_by(|(_, one), (_, other)| {
        let start = |part: &super::Part| part.shard.span().start().to_vec();
        start(one).cmp(&start(other))
    });
    let spans: Vec<(Span, Version)> = touched
        .iter()
        .map(|(_, part)| (part.shard.span().clone(), part.draft.read_at()))
        .collect();
    let decided = touched.iter().find(|(_, part)| {
        let holds = |key: &Vec<u8>| part.shard.span().contains(key);
        written.as_ref().is_none_or(holds)
    });
    let Some((primary_shard, first)) = decided else {
        return Ending::Out(Transacted::Committed(Version::ZERO));
    };
    let key = written.unwrap_or_else(|| first.shard.span().start().to_vec());
    let ttl = lock_ttl(first.assurance);
    let plan = coordinator.plan(*primary_shard, Primary::new(namespace, key), ttl);
    let Some(claim) = Claim::new(call, ran, read, spans) else {
        return Ending::Out(Transacted::Rejected);
    };
    let prepares = touched
        .into_iter()
        .enumerate()
        .map(|(place, (id, part))| {
            let ahead = Ahead::new(plan.txn(), claim.clone(), place)?;
            let command = Command::Ahead(Box::new(ahead)).encode().ok()?;
            Some((id, part.shard, command.into_command()))
        })
        .collect::<Option<Vec<Outgoing>>>();
    match prepares {
        Some(prepares) => coordinator.carry_out(plan, prepares).await,
        None => Ending::Out(Transacted::Rejected),
    }
}

/// A shard the transaction touched, with its part.
type Touched = (ShardId, super::Part);

/// Why a call that reads more keys and spans than one may was not run.
pub(super) fn too_many() -> Error {
    Error::Failed("the call read more keys and spans than one runs ahead".to_owned())
}
