//! What becomes of the versions of a ledger's apps that CI jobs bring, and of
//! what its members saw of the keys that check them.

use oleaph_storage::Command;

use super::Settled;
use crate::committee::{Endorsement, Vouchers};
use crate::replica::rules::apps::{Apps, Delivery, Sighting};
use crate::view::Time;

/// What becomes at `now` of `sighting`, a key that a member of the committee
/// of `vouchers` saw on the list of a CI service, if `by` signs it.
pub(super) fn saw(
    apps: &mut Apps,
    (sighting, by): (&[u8], &Endorsement),
    (vouchers, now): (&Vouchers, Time),
) -> Settled {
    let statement = Sighting::statement(sighting, vouchers.domain());
    let member = by.signer();
    let signed = vouchers.committee();
    if let Err(rejection) = signed.check(member, &statement, by.signature()) {
        return Settled::Refused(rejection);
    }
    let saw = apps.saw(member, sighting, now);
    saw.map_or_else(Settled::Disallowed, |()| Settled::Seen)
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
