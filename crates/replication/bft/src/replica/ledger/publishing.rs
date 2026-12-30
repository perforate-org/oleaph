//! What becomes of what a ledger's apps are brought by others than their
//! callers: versions, by CI jobs, and by the shard's members, answers to what
//! they asked for and what those saw of the keys that check the jobs.

use oleaph_consensus::NodeId;
use oleaph_storage::{Command, FieldedState};

use super::Settled;
use crate::committee::{Endorsement, Vouchers};
use crate::replica::imports::moment;
use crate::replica::rules::apps::{self, Apps, Delivery, Sighting};
use crate::view::Time;

/// Which member of the committee of `vouchers` says `statement`, if `by` signs
/// it.
fn sayer(by: &Endorsement, statement: &[u8], vouchers: &Vouchers) -> Result<NodeId, Settled> {
    let member = by.signer();
    let signed = vouchers.committee();
    let checked = signed.check(member, statement, by.signature());
    checked.map_err(Settled::Refused).map(|()| member)
}

/// What becomes at `now` of `answer`, which a member of the committee of
/// `vouchers` gives to a request of an app, one of those of the shard whose
/// keys are `kv`, if `by` signs it.
pub(super) fn answered(
    (apps, kv): (&mut Apps, &FieldedState),
    (answer, by): (&[u8], &Endorsement),
    (vouchers, now): (&Vouchers, Time),
) -> Settled {
    let statement = apps::statement(answer, vouchers.domain());
    let mut answered = |member| apps.answered((kv, moment(now)), member, answer);
    sayer(by, &statement, vouchers).map_or_else(
        |refused| refused,
        |member| answered(member).map_or_else(Settled::Disallowed, |()| Settled::Answered),
    )
}

/// What becomes at `now` of `sighting`, a key that a member of the committee
/// of `vouchers` saw on the list of a CI service, if `by` signs it.
pub(super) fn saw(
    apps: &mut Apps,
    (sighting, by): (&[u8], &Endorsement),
    (vouchers, now): (&Vouchers, Time),
) -> Settled {
    let statement = Sighting::statement(sighting, vouchers.domain());
    let mut saw = |member| apps.saw(member, sighting, now);
    sayer(by, &statement, vouchers).map_or_else(
        |refused| refused,
        |member| saw(member).map_or_else(Settled::Disallowed, |()| Settled::Seen),
    )
}

/// The version that `delivery`, a [`Delivery`] as it encodes, has the shard
/// put in place in a block of the committee of `vouchers`.
///
/// # Errors
///
/// What became of it, if it puts none in place.
pub(super) fn version(
    apps: &mut Apps,
    delivery: &[u8],
    (vouchers, now): (&Vouchers, Time),
) -> Result<Command, Settled> {
    let delivery = Delivery::decode(delivery).map_err(|_| Settled::Garbled)?;
    let version = apps.deliver(delivery, (vouchers.committee(), now));
    version
        .map_err(Settled::Disallowed)?
        .ok_or(Settled::Delivered)
}
