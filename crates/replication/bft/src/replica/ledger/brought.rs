//! What becomes of what comes to a ledger with no caller's signature:
//! what one member of the committee says, the versions that CI jobs bring, and
//! the changes that a quorum of the committee or the registry's signed.

use oleaph_codec::Reader;
use oleaph_consensus::NodeId;
use oleaph_storage::{Command, FieldedState};

use super::Settled;
use crate::checkpoint::Succession;
use crate::committee::{Endorsement, Vouchers};
use crate::rejection::Rejection;
use crate::replica::imports::moment;
use crate::replica::listing;
use crate::replica::rules::apps::{self, Apps, Delivery, Report, Sighting};
use crate::replica::rules::shared::Tenant;
use crate::replica::terms::{AmendmentCertificate, Terms};
use crate::view::Time;

/// Which member of the committee of `vouchers` says `statement`, if `by` is its
/// signature.
fn signer(statement: &[u8], by: &Endorsement, vouchers: &Vouchers) -> Result<NodeId, Rejection> {
    let member = by.signer();
    let committee = vouchers.committee();
    committee.check(member, statement, by.signature())?;
    Ok(member)
}

/// What becomes at `now` of `answer`, which a member of the committee of
/// `vouchers` gives to a request of an app of `kv`, if `by` signs it, and the
/// space it is counted for, if any.
pub(super) fn answered(
    apps: &mut Apps,
    (answer, by): (&[u8], &Endorsement),
    (kv, vouchers, now): (&FieldedState, &Vouchers, Time),
) -> (Settled, Option<Tenant>) {
    let statement = apps::statement(answer, vouchers.domain());
    let member = match signer(&statement, by, vouchers) {
        Err(rejection) => return (Settled::Refused(rejection), None),
        Ok(member) => member,
    };
    match apps.answered((kv, moment(now)), member, answer) {
        Err(disallowed) => (Settled::Disallowed(disallowed), None),
        Ok(tenant) => (Settled::Answered, tenant),
    }
}

/// What becomes of `report`, which a member of the committee of `vouchers`
/// makes of a new version of an app, if `by` signs it.
pub(super) fn reported(
    apps: &mut Apps,
    (report, by): (&[u8], &Endorsement),
    vouchers: &Vouchers,
) -> Settled {
    let statement = Report::statement(report, vouchers.domain());
    match signer(&statement, by, vouchers) {
        Err(rejection) => Settled::Refused(rejection),
        Ok(member) => apps
            .reported(member, report)
            .map_or_else(Settled::Disallowed, |()| Settled::Reported),
    }
}

/// What becomes at `now` of `sighting`, a key that a member of the committee
/// of `vouchers` saw on the list of a CI service, if `by` signs it.
pub(super) fn saw(
    apps: &mut Apps,
    (sighting, by): (&[u8], &Endorsement),
    (vouchers, now): (&Vouchers, Time),
) -> Settled {
    let statement = Sighting::statement(sighting, vouchers.domain());
    match signer(&statement, by, vouchers) {
        Err(rejection) => Settled::Refused(rejection),
        Ok(member) => apps
            .saw(member, sighting, now)
            .map_or_else(Settled::Disallowed, |()| Settled::Seen),
    }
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

/// What becomes of the amendment `bytes`, by the committee of `vouchers`.
pub(super) fn amended(terms: &mut Terms, bytes: &[u8], vouchers: &Vouchers) -> Settled {
    let mut reader = Reader::new(bytes);
    let certificate = AmendmentCertificate::decode(&mut reader)
        .and_then(|certificate| reader.finish().map(|()| certificate));
    certificate.map_or(Settled::Garbled, |certificate| {
        let amended = terms.amend(&certificate, vouchers);
        amended.map_or_else(Settled::Refused, Settled::Amended)
    })
}

/// What becomes of the succession of the registry that `bytes` hold.
pub(super) fn succeeded(terms: &mut Terms, bytes: &[u8]) -> Settled {
    let mut reader = Reader::new(bytes);
    let succession =
        Succession::decode(&mut reader).and_then(|succession| reader.finish().map(|()| succession));
    succession.map_or(Settled::Garbled, |succession| {
        let succeeded = listing::succeed(terms, &succession);
        succeeded.map_or_else(Settled::Unlisted, Settled::Succeeded)
    })
}
