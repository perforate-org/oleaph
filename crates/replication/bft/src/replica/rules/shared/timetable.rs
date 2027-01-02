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
//! 0x07, nine times | number, 8 bytes                      empty
//! 0x08, nine times | service, 1 byte | number, 8 bytes    empty
//! 0x09, nine times | number, 8 bytes                      empty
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
//!
//! The third names each space listed whose apps await an answer of the web, so
//! that the members that are to send the requests need not look in every one.
//! The fourth names those that have the jobs of a CI [service](Common) publish
//! their apps, for the members to look at its keys while there is one. The last
//! names those with a new version of an app on its way to everybody, for the
//! members to look at how it fares.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Bound;
use std::time::Duration;

use oleaph_jobs::Issuer;
use oleaph_storage::{
    Abort, Barred, Command, Deadline, End, FieldedState, Letter, Outcome, Prefix, Timer, WriteBatch,
};

use super::{Residence, Standing, Tenant};
use crate::rejection::{Fault, Undone};
use crate::replica::rules::Disallowed;
use crate::replica::rules::roster::{Common, Roster};

/// What the keys of the list start with, past every space's and the shard's
/// other keys.
const LISTED: [u8; 9] = [0x05; 9];

/// What the keys that tell where each space is in the list start with.
const PLACED: [u8; 9] = [0x06; 9];

/// What the keys that name the spaces whose apps await an answer of the web
/// start with.
const ASKING: [u8; 9] = [0x07; 9];

/// What the keys that name the spaces whose apps the jobs of a CI service
/// publish start with, before the service.
const PUBLISHING: [u8; 9] = [0x08; 9];

/// What the keys that name the spaces with a version on its way to everybody
/// start with.
const ROLLING: [u8; 9] = [0x09; 9];

/// The most timers that one height fires, however little they burn: the rest
/// wait for the next.
const MOST: usize = 256;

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

    /// The moment.
    pub(crate) const fn at(self) -> Deadline {
        self.at
    }

    /// Has `ledger` fire the next timer of the space, if it is due at `now` and
    /// the space may call an app: it is gone then, whatever its call comes to,
    /// unless that is to be made again, at the next height. Else the shard
    /// looks again later.
    fn keep(self, ledger: &mut impl Fires, now: Deadline) -> Result<(), Fault> {
        let tenant = self.tenant;
        let area = tenant.prefix();
        let most = ledger.waiting(&area).saturating_add(2);
        let timers = ledger.held().timers(&area, most)?;
        let timers = timers.into_iter();
        let mut timers = timers.filter(|timer| !ledger.waits((&area, timer.key())));
        let (first, second) = (timers.next(), timers.next());
        drop(timers);
        let [due, then] = [&first, &second].map(|timer| timer.as_ref().map(Timer::due));
        let (at, gone) = match first.filter(|timer| timer.due() <= now) {
            None => (due, None),
            Some(timer) => {
                let (fired, length) = (timer.gone(), timer.length());
                let key = timer.key().to_vec();
                let task = timer.into_command(now);
                let admitted = match &task {
                    Some((call, _letter)) => ledger.admit(call, length)?,
                    None => Ok(()),
                };
                match admitted {
                    Ok(()) => (then, Some((fired, task.map(|task| (key, task))))),
                    Err(again) => (again, None),
                }
            }
        };
        let (batch, task) = match gone {
            Some((fired, task)) => (fired, task),
            None => (WriteBatch::new(), None),
        };
        let batch = meet(ledger.held(), (tenant, at), batch)?;
        let fired = task.map(|(key, task)| {
            let value = ledger.held().get(&key)?.map(Cow::into_owned);
            Ok::<_, Fault>(Fired::new((key, value.unwrap_or_default()), task))
        });
        let fired = fired.transpose()?;
        ledger.write_down(batch)?;
        fired.map_or(Ok(()), |fired| ledger.call(tenant, fired))
    }
}

/// Has `ledger` write `again`, which holds a timer of the space whose call is to
/// be made again, and look at those of the space once more at `at`, or before if
/// it was to.
pub(crate) fn put_off(
    ledger: &mut impl Fires,
    (tenant, at): (Tenant, Deadline),
    again: WriteBatch,
) -> Result<(), Fault> {
    let again = meet(ledger.held(), (tenant, Some(at)), again)?;
    ledger.write_down(again)
}

/// The moment that `bytes` say.
const fn moment(bytes: [u8; 8]) -> Deadline {
    Deadline::from_nanos(u64::from_be_bytes(bytes))
}

/// A key and the value that the shard held under it.
type Held = (Vec<u8>, Vec<u8>);

/// A call, and the message that it delivers if it does.
type Makes = (Command, Option<Letter>);

/// A timer that fires.
#[derive(Debug)]
pub(crate) struct Fired {
    held: Held,
    makes: Makes,
}

impl Fired {
    /// The one that the shard held as `held`, a key and its value, which has it
    /// make `call`, which delivers `letter` if it does.
    pub(crate) const fn new(held: Held, makes: Makes) -> Self {
        Self { held, makes }
    }

    /// The key and the value, then the call and the letter.
    pub(crate) fn into_parts(self) -> (Held, Makes) {
        (self.held, self.makes)
    }
}

/// What fires the timers of a height, a ledger.
pub(crate) trait Fires {
    /// The state of its shard.
    fn held(&self) -> &FieldedState;

    /// Whether what its apps asked for has to wait for another height.
    fn rests(&self) -> bool;

    /// Counts `call`, which `length` bytes say, for the space it is of, before
    /// it is made. The inner error is when to look at that one again, if it
    /// may not: `None` when that is not before its record changes.
    ///
    /// # Errors
    ///
    /// When this member failed.
    fn admit(
        &mut self,
        call: &Command,
        length: usize,
    ) -> Result<Result<(), Option<Deadline>>, Fault>;

    /// Writes `batch`, if it says anything.
    ///
    /// # Errors
    ///
    /// When this member failed.
    fn write_down(&mut self, batch: WriteBatch) -> Result<(), Fault>;

    /// How many calls of the space of `area` are not done yet.
    fn waiting(&self, area: &Prefix) -> usize;

    /// Whether one of them is for the timer of the area under this key.
    fn waits(&self, timer: (&Prefix, &[u8])) -> bool;

    /// Makes the call of `fired`, of an app of `tenant`, and counts what it
    /// burned. Once it is done, the handler of the message that it delivers, if it
    /// does, is told the reply. The shard holds the timer again until then.
    ///
    /// # Errors
    ///
    /// When this member failed.
    fn call(&mut self, tenant: Tenant, fired: Fired) -> Result<(), Fault>;
}

/// Has `ledger` fire the timers that are due at `now`, the first first, as many
/// as one height may.
///
/// # Errors
///
/// When this member failed.
pub(crate) fn fire(ledger: &mut impl Fires, now: Deadline) -> Result<(), Fault> {
    for _ in 0..MOST {
        let first = Appointment::first(ledger.held())?;
        match first.filter(|first| first.at <= now) {
            Some(due) if !ledger.rests() => due.keep(ledger, now)?,
            _ => break,
        }
    }
    Ok(())
}

/// `batch`, which also has the shard whose state is `kv` look at the timers of
/// `tenant` at `at` next, or no more.
///
/// # Errors
///
/// When `kv` cannot be read.
fn meet(
    kv: &FieldedState,
    (tenant, at): (Tenant, Option<Deadline>),
    batch: WriteBatch,
) -> Result<WriteBatch, Fault> {
    let place = [PLACED.as_slice(), &tenant.get().to_be_bytes()].concat();
    let held = kv.get(&place)?;
    let before = held.and_then(|held| Some(moment((*held).try_into().ok()?)));
    if before == at {
        return Ok(batch);
    }
    let key = |when| Appointment { tenant, at: when }.key();
    let batch = match before {
        Some(before) => batch.delete(key(before)),
        None => batch,
    };
    Ok(match at {
        Some(at) => batch.put(place, at.nanos().to_be_bytes()).put(key(at), []),
        None => batch.delete(place),
    })
}

/// The spaces of the shard whose state is `kv` with apps that await an answer
/// of the web.
///
/// # Errors
///
/// When `kv` cannot be read.
pub(crate) fn asking(kv: &FieldedState) -> Result<Vec<Tenant>, Fault> {
    named(kv, &ASKING)
}

/// Those with a version of an app on its way to everybody.
///
/// # Errors
///
/// When `kv` cannot be read.
pub(crate) fn rolling(kv: &FieldedState) -> Result<Vec<Tenant>, Fault> {
    named(kv, &ROLLING)
}

/// The spaces that the keys of `kv` name that start with `list`.
fn named(kv: &FieldedState, list: &[u8; 9]) -> Result<Vec<Tenant>, Fault> {
    let past = End::past_prefix(list);
    let mut tenants = Vec::new();
    for entry in kv.range(Bound::Included(list), past.bound()) {
        let (key, _empty) = entry?;
        let number = key.strip_prefix(list).map(<[u8; 8]>::try_from);
        let number = number.and_then(Result::ok).map(u64::from_be_bytes);
        tenants.extend(number.map(Tenant::new));
    }
    Ok(tenants)
}

/// `batch`, which also has `key` be in `kv` if there is a `reason` for it, and
/// not be there if there is none.
///
/// # Errors
///
/// When `kv` cannot be read.
fn mark<T>(
    kv: &FieldedState,
    (key, reason): (Vec<u8>, Option<T>),
    batch: WriteBatch,
) -> Result<WriteBatch, Fault> {
    let is_there = kv.get(&key)?.is_some();
    Ok(match (reason.is_some(), is_there) {
        (true, false) => batch.put(key, []),
        (false, true) => batch.delete(key),
        (true, true) | (false, false) => batch,
    })
}

/// Whether a new version of an app of the space of an area is on its way to
/// everybody, by the state of its shard.
pub(crate) type Rolls = fn(&FieldedState, &Prefix) -> Result<bool, Fault>;

/// `batch`, which also lists each of `tenants` as its timers, what its apps
/// asked the web, whether it `rolls` and its record in `kv` have it.
///
/// # Errors
///
/// When `kv` cannot be read.
pub(super) fn list(
    (kv, rolls): (&FieldedState, Rolls),
    tenants: &BTreeSet<Tenant>,
    batch: WriteBatch,
) -> Result<WriteBatch, Fault> {
    tenants.iter().try_fold(batch, |batch, tenant| {
        // One whose record does not read has no app that runs.
        let tenancy = Undone::apart(Residence::tenancy(kv, *tenant))?
            .ok()
            .flatten();
        let area = tenant.prefix();
        let is_there = tenancy.is_some_and(|kept| kept.standing() != Standing::Ended);
        let (at, asks, roster, rollouts) = if is_there {
            let first = kv.timers(&area, 1)?;
            let asked = kv.requests(&area, 1)?;
            let roster = Undone::apart(Roster::of(kv, &area))?;
            (
                first.first().map(Timer::due),
                asked.into_iter().next(),
                roster.unwrap_or_default(),
                rolls(kv, &area)?.then_some(()),
            )
        } else {
            (None, None, Roster::default(), None)
        };
        let number = tenant.get().to_be_bytes();
        let in_list = |list: &[u8; 9]| [list.as_slice(), &number].concat();
        let batch = meet(kv, (*tenant, at), batch)?;
        let batch = mark(kv, (in_list(&ASKING), asks), batch)?;
        let batch = mark(kv, (in_list(&ROLLING), rollouts), batch)?;
        Common::ALL.into_iter().try_fold(batch, |batch, service| {
            let key = [PUBLISHING.as_slice(), &[service.tag()], &number].concat();
            let publishes = roster.services().find(|one| *one == service);
            mark(kv, (key, publishes), batch)
        })
    })
}

/// The CI services whose jobs publish apps of spaces of the shard whose state
/// is `kv`.
///
/// # Errors
///
/// When `kv` cannot be read.
pub(crate) fn services(kv: &FieldedState) -> Result<Vec<Issuer>, Fault> {
    let mut found = Vec::new();
    for service in Common::ALL {
        let first = [PUBLISHING.as_slice(), &[service.tag()]].concat();
        let past = End::past_prefix(&first);
        let named = kv.range(Bound::Included(&first), past.bound()).next();
        if named.transpose()?.is_some() {
            found.extend(service.issuer());
        }
    }
    Ok(found)
}

/// When to look again at the timers of a space whose next call is `refused` at
/// `now`; `None` when that is not before its record changes.
pub(crate) fn again(refused: &Disallowed, now: Deadline) -> Option<Deadline> {
    let Outcome::Aborted(Abort::Barred(why)) = refused.outcome() else {
        return None;
    };
    match why {
        Barred::Spent => Some(now.after(UNTIL_SHARE)),
        Barred::Full => Some(now.after(UNTIL_ROOM)),
        Barred::Unpaid | Barred::Unallowed | _ => None,
    }
}
