//! Which lane each command clients hand to a replica waits in.
//!
//! On a shard that many spaces share, a command waits with the others
//! of the space it is for if one of the space's writers signed it.
//! Whatever anyone else sends waits with that of all others like them: were
//! a name enough, anyone could have the writers of a space wait behind
//! what they send for it.
//!
//! Who may write to a space the ledger says, which is busy while a
//! height applies. So the replica remembers whom it lately said that of,
//! for [`KEPT`] at most: one who may write no more is told so as their
//! commands apply, and until then waits with those who may.

use std::collections::BTreeMap;
use std::time::Duration;

use oleaph_crypto::Principal;
use oleaph_storage::Command;
use parking_lot::Mutex;

use crate::dag::{Holding, Lane};
use crate::order::{Gist, Order};
use crate::replica::{Residence, Tenant};
use crate::view::Time;

/// How long it is taken that one who may write to a space still may.
const KEPT: Duration = Duration::from_secs(10);

/// How many writers are remembered: with more, all are looked up anew.
const MOST: usize = 4096;

/// What tells the lanes of a shard's commands apart.
#[derive(Debug)]
pub(super) enum Usher {
    /// Nobody shares the shard: all clients send waits together, but for
    /// what the committee changes.
    Alone,
    /// Spaces share it. These writers were lately found to be ones, at
    /// these times.
    Shared(Mutex<BTreeMap<(Tenant, Principal), Time>>),
}

impl Usher {
    /// That of the shard `holding` holds.
    pub(super) fn of(holding: &Holding) -> Self {
        let quota = holding.ledger().quota();
        match quota {
            None => Self::Alone,
            Some(_) => Self::Shared(Mutex::default()),
        }
    }

    /// The lane that the order of `gist`, handed in at `now`, waits in:
    /// `good` tells whether whoever it says signed it did.
    pub(super) fn lane(
        &self,
        holding: &Holding,
        (gist, now): (&Gist, Time),
        good: impl FnOnce() -> bool,
    ) -> Lane {
        match **gist {
            Order::Change(_)
            | Order::Endorse(..)
            | Order::Reshape(..)
            | Order::Next(_)
            | Order::Answer(..)
            | Order::Seen(..)
            | Order::Report(..) => {
                return Lane::Committee;
            }
            Order::Tick | Order::Ask | Order::Deal(..) => return Lane::Node,
            Order::Command(_)
            | Order::Batch(_)
            | Order::Grounded(..)
            | Order::Import(..)
            | Order::Amend(_)
            | Order::List(_)
            | Order::Succeed(_)
            | Order::Deliver(_)
            | Order::Carry(_) => {}
        }
        let Self::Shared(known) = self else {
            return Lane::Node;
        };
        // One key signed all a batch holds: what it may write to first
        // answers for the rest.
        gist.leading()
            .and_then(writer)
            .filter(|writer| good() && writes(known, holding, *writer, now))
            .map_or(Lane::Strangers, |(tenant, _)| Lane::Tenant(tenant.get()))
    }
}

/// The space whose keys alone `command` is of, with its `sender`.
fn writer((sender, command): (Principal, Command)) -> Option<(Tenant, Principal)> {
    Some((Tenant::of(&command)?, sender))
}

/// Whether `writer` may write to that space, as `holding` says now or
/// it is `known` to have said shortly before.
fn writes(
    known: &Mutex<BTreeMap<(Tenant, Principal), Time>>,
    holding: &Holding,
    writer: (Tenant, Principal),
    now: Time,
) -> bool {
    let said = known.lock().get(&writer).copied();
    if said.is_some_and(|said| now < said.after(KEPT)) {
        return true;
    }
    let (tenant, sender) = writer;
    let tenancy = Residence::tenancy(holding.ledger().kv(), tenant)
        .ok()
        .flatten();
    let may = tenancy.is_some_and(|tenancy| tenancy.admits(sender));
    let mut known = known.lock();
    if may {
        if known.len() >= MOST {
            known.clear();
        }
        let _before = known.insert(writer, now);
    } else {
        let _before = known.remove(&writer);
    }
    drop(known);
    may
}
