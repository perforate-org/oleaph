//! What becomes of the versions of a ledger's apps that CI jobs bring, and of
//! what its members say: which keys that check them they saw, and what the web
//! answered an app.

use oleaph_storage::{Command, FieldedState};

use super::Settled;
use crate::committee::{Endorsement, Vouchers};
use crate::rejection::Rejection;
use crate::replica::imports::moment;
use crate::replica::rules::apps::{Apps, Delivery, Sighting, statement};
use crate::view::Time;

/// What becomes at `now` of `sighting`, a key that a member of the committee
/// of `vouchers` saw on the list of a CI service, if `by` signs it.
pub(super) fn saw(
    apps: &mut Apps,
    (sighting, by): (&[u8], &Endorsement),
    (vouchers, now): (&Vouchers, Time),
) -> Settled {
    let statement = Sighting::statement(sighting, vouchers.domain());
    if let Err(rejection) = signed(&statement, by, vouchers) {
        return Settled::Refused(rejection);
    }
    let saw = apps.saw(by.signer(), sighting, now);
    saw.map_or_else(Settled::Disallowed, |()| Settled::Seen)
}

/// What becomes at `now` of `answer`, which a member of the committee of
/// `vouchers` gives to a request of an app of the shard that holds `kv`, if
/// `by` signs it.
pub(super) fn answered(
    apps: &mut Apps,
    kv: &FieldedState,
    (answer, by): (&[u8], &Endorsement),
    (vouchers, now): (&Vouchers, Time),
) -> Settled {
    let statement = statement(answer, vouchers.domain());
    if let Err(rejection) = signed(&statement, by, vouchers) {
        return Settled::Refused(rejection);
    }
    let answered = apps.answered((kv, moment(now)), by.signer(), answer);
    answered.map_or_else(Settled::Disallowed, |()| Settled::Answered)
}

/// Whether `by`, a member of the committee of `vouchers`, signs `statement`.
fn signed(statement: &[u8], by: &Endorsement, vouchers: &Vouchers) -> Result<(), Rejection> {
    let committee = vouchers.committee();
    committee.check(by.signer(), statement, by.signature())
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
