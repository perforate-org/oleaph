//! The rollouts of the apps of a space that shares its shard: the space keeps
//! them among its keys, and takes them along when it moves.
//!
//! No such space has another shard, so its members find all by themselves. The
//! ledger acts as it hears the last member that it takes, as it would have to
//! look at every space at each height otherwise. So a member that finds that a
//! version may go on before the ledger's clock says so is to say it again.

use oleaph_codec::Reader;
use oleaph_storage::{FieldedState, Installed, Prefix, WriteBatch};

use super::{Outlook, Phase, Rollouts, Tracked};
use crate::rejection::{Fault, Faulty as _, Undone};
use crate::replica::rules::Disallowed;

/// Those of the space of `area`, as `kv` has them.
///
/// # Errors
///
/// When `kv` cannot be read, or what it holds does not read.
pub(crate) fn of(kv: &FieldedState, area: &Prefix) -> Result<Rollouts, Undone<Disallowed>> {
    let Some(held) = kv.get(&Installed::rollouts(area)).faulty()? else {
        return Ok(Rollouts::new());
    };
    let mut reader = Reader::new(&held);
    let read = Rollouts::decode(&mut reader).and_then(|read| reader.finish().map(|()| read));
    Ok(read.map_err(|_| Disallowed::new("the rollouts of the space are garbled"))?)
}

/// What has the space of `area` keep `rollouts`.
///
/// # Errors
///
/// When they do not encode.
pub(crate) fn keeping(rollouts: &Rollouts, area: &Prefix) -> Result<WriteBatch, Disallowed> {
    let key = Installed::rollouts(area);
    if rollouts.0.is_empty() {
        return Ok(WriteBatch::new().delete(key));
    }
    let mut out = Vec::new();
    rollouts.encode(&mut out).map_err(Disallowed::new)?;
    Ok(WriteBatch::new().put(key, out))
}

/// Whether the members are to look at any of those of the space of `area`. Not
/// at those that do not read.
///
/// # Errors
///
/// When `kv` cannot be read.
pub(crate) fn are_open(kv: &FieldedState, area: &Prefix) -> Result<bool, Fault> {
    let is_open = |tracked: &Tracked| match tracked.rollout.phase() {
        Phase::Underway(_) => true,
        Phase::Through => tracked.outlook == Outlook::Open,
        Phase::Stopped => false,
    };
    let rollouts = Undone::apart(of(kv, area))?;
    Ok(rollouts.is_ok_and(|rollouts| rollouts.0.values().any(is_open)))
}
