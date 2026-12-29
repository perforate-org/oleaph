//! When the next timer of each space is due: what a shard goes by that fires
//! those of the apps of many spaces.
//!
//! A space keeps its timers among its own keys, by their moments
//! ([`Timer`](oleaph_storage::Timer)). Looking there in every space at every
//! height would cost more, the more spaces there are. So the shard lists the
//! spaces that have any, each once, by the moment it is to look at that one
//! next, and looks at the head of the list alone.
//!
//! ```text
//! 0x05, nine times | moment, 8 bytes | number, 8 bytes    empty
//! 0x06, nine times | number, 8 bytes                      moment, 8 bytes
//! ```
//!
//! Both numbers and moments are high byte first. The first byte repeats so
//! that no such key looks like one of a space, whose ninth byte is less.
//!
//! A space is listed while it is on the shard and did not
//! [end](Standing::Ended). Whatever changes its timers or its record has the
//! shard list it anew at the end of the height. So one that comes brings its
//! timers, one that went is not looked at any more, and one that is taken off
//! the list as nothing is left of what was paid for it is back once more is.

use std::collections::BTreeSet;
use std::ops::Bound;
use std::time::Duration;

use oleaph_storage::{Abort, Barred, Deadline, End, FieldedState, Outcome, WriteBatch};

use super::{Residence, Standing, Tenant};
use crate::rejection::{Fault, Undone};
use crate::replica::rules::Disallowed;

/// What the keys of the list start with, past every space's and the shard's
/// other keys.
const LISTED: [u8; 9] = [0x05; 9];

/// What the keys that tell where each space is in the list start with.
const PLACED: [u8; 9] = [0x06; 9];

/// For how long the timers of a space wait that holds as much as it may: it is
/// to remove something first, which nobody tells the shard of.
const UNTIL_ROOM: Duration = Duration::from_secs(60);

/// For how long those of one wait that used its share for the second.
const UNTIL_SHARE: Duration = Duration::from_secs(1);

/// That a shard is to look at the timers of a space at a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Appointment {
    tenant: Tenant,
    at: Deadline,
}

impl Appointment {
    /// The first of the shard whose state is `kv`.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read.
    pub(crate) fn first(kv: &FieldedState) -> Result<Option<Self>, Fault> {
        let past = End::past_prefix(&LISTED);
        let mut listed = kv.range(Bound::Included(&LISTED), past.bound());
        let first = listed.next().transpose()?;
        Ok(first.and_then(|(key, _)| Self::read(&key)))
    }

    /// The one whose key in the list is `key`.
    fn read(key: &[u8]) -> Option<Self> {
        let (at, number) = key.strip_prefix(&LISTED)?.split_first_chunk()?;
        Some(Self {
            tenant: Tenant::new(u64::from_be_bytes(number.try_into().ok()?)),
            at: moment(*at),
        })
    }

    /// Its key in the list.
    fn key(self) -> Vec<u8> {
        let at = self.at.nanos().to_be_bytes();
        let number = self.tenant.get().to_be_bytes();
        [LISTED.as_slice(), &at, &number].concat()
    }

    /// The space whose timers it is about.
    pub(crate) const fn tenant(self) -> Tenant {
        self.tenant
    }

    /// The moment.
    pub(crate) const fn at(self) -> Deadline {
        self.at
    }
}

/// The moment that `bytes` say.
const fn moment(bytes: [u8; 8]) -> Deadline {
    Deadline::from_nanos(u64::from_be_bytes(bytes))
}

/// `batch`, which also has the shard whose state is `kv` look at the timers of
/// `tenant` at `at` next, or no more.
///
/// # Errors
///
/// When `kv` cannot be read.
pub(crate) fn meet(
    kv: &FieldedState,
    (tenant, at): (Tenant, Option<Deadline>),
    batch: WriteBatch,
) -> Result<WriteBatch, Fault> {
    let place = [PLACED.as_slice(), &tenant.get().to_be_bytes()].concat();
    let held = kv.get(&place)?;
    let before = held.and_then(|at| Some(moment((*at).try_into().ok()?)));
    if before == at {
        return Ok(batch);
    }
    let key = |at| Appointment { tenant, at }.key();
    let batch = before
        .into_iter()
        .fold(batch, |batch, at| batch.delete(key(at)));
    Ok(match at {
        Some(at) => batch.put(place, at.nanos().to_be_bytes()).put(key(at), []),
        None => batch.delete(place),
    })
}

/// `batch`, which also lists each of `tenants` as its timers and its record in
/// `kv` have it.
///
/// # Errors
///
/// When `kv` cannot be read.
pub(super) fn list(
    kv: &FieldedState,
    tenants: &BTreeSet<Tenant>,
    batch: WriteBatch,
) -> Result<WriteBatch, Fault> {
    tenants.iter().try_fold(batch, |batch, tenant| {
        // One whose record does not read has no app that runs.
        let tenancy = Undone::apart(Residence::tenancy(kv, *tenant))?
            .ok()
            .flatten();
        let at = if tenancy.is_some_and(|kept| kept.standing() != Standing::Ended) {
            let first = kv.timers(&tenant.prefix(), 1)?;
            first.first().map(oleaph_storage::Timer::due)
        } else {
            None
        };
        meet(kv, (*tenant, at), batch)
    })
}

/// When to look again at the timers of a space whose next call is `refused` at
/// `now`; `None` when that is not before its record changes.
pub(crate) fn again(refused: &Disallowed, now: Deadline) -> Option<Deadline> {
    match refused.outcome() {
        Outcome::Aborted(Abort::Barred(Barred::Spent)) => Some(now.after(UNTIL_SHARE)),
        Outcome::Aborted(Abort::Barred(Barred::Full)) => Some(now.after(UNTIL_ROOM)),
        _ => None,
    }
}
