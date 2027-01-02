//! What becomes of what comes to a ledger with no caller's signature:
//! what one member of the committee says, the versions that CI jobs bring, and
//! the changes that a quorum of the committee or the registry's signed.

use oleaph_changes::Author;
use oleaph_codec::Reader;
use oleaph_consensus::NodeId;
use oleaph_jobs::Issuer;
use oleaph_shard::Applied;
use oleaph_storage::{Command, Config, FieldedState, Install, Outcome};

use super::{IngressId, Ledger, Receipt, Settled};
use crate::checkpoint::Succession;
use crate::committee::{Committee, Endorsement, Vouchers};
use crate::rejection::{Fault, Rejection, Undone};
use crate::replica::imports::moment;
use crate::replica::listing;
use crate::replica::rules::Disallowed;
use crate::replica::rules::apps::{
    self, Apps, Arrival, Consignment, Delivery, Lineups, Owed, Putting, Report, Sighting,
};
use crate::replica::rules::shared::{self, Quota, Tenant};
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

/// What becomes on `desk` at `now` of `report`, which a member of the committee
/// of `vouchers` makes of a new version of an app, if `by` signs it.
///
/// # Errors
///
/// As for all that applies a command.
pub(super) fn reported(
    desk: &mut impl Shares,
    (report, by): (&[u8], &Endorsement),
    (vouchers, now): (&Vouchers, Time),
) -> Result<Settled, Fault> {
    let statement = Report::statement(report, vouchers.domain());
    let member = match signer(&statement, by, vouchers) {
        Err(rejection) => return Ok(Settled::Refused(rejection)),
        Ok(member) => member,
    };
    let Ok(report) = Report::decode(report) else {
        return Ok(Settled::Disallowed(Disallowed::new("not a report")));
    };
    let is_shared = desk.share_of_each().is_some();
    let (apps, kv) = desk.parts();
    let Some(tenant) = report.space() else {
        let heard = apps.reported(member, &report);
        return Ok(heard.map_or_else(Settled::Disallowed, |()| Settled::Reported));
    };
    if !is_shared {
        return Ok(Settled::Disallowed(unshared()));
    }
    let on = (vouchers.committee(), now);
    let comes = apps.reported_within(kv, (tenant, member, &report), on);
    let commands = match Undone::apart(comes)? {
        Ok(commands) => commands,
        Err(why) => return Ok(Settled::Disallowed(why)),
    };
    for command in commands {
        let _applied: Option<Applied> = desk.change(command)?;
    }
    desk.follow(tenant, None)?;
    Ok(Settled::Reported)
}

/// What becomes of `sighting`, a key that a member of the committee of
/// `vouchers` saw on the list of a CI service, if `by` signs it: at a time, on
/// a shard whose spaces have the jobs of some services publish.
pub(super) fn saw(
    apps: &mut Apps,
    (sighting, by): (&[u8], &Endorsement),
    (vouchers, on): (&Vouchers, (Time, &[Issuer])),
) -> Settled {
    let statement = Sighting::statement(sighting, vouchers.domain());
    match signer(&statement, by, vouchers) {
        Err(rejection) => Settled::Refused(rejection),
        Ok(member) => apps
            .saw(member, sighting, on)
            .map_or_else(Settled::Disallowed, |()| Settled::Seen),
    }
}

/// What whoever names a space of a shard that none share is told.
fn unshared() -> Disallowed {
    Disallowed::new("spaces do not share the shard")
}

/// What the shard that has `apps`, whose spaces may use so much if they share
/// it, applies for `consignment`, of `tenant`, in a block of a committee at a
/// time, and who has it do so.
///
/// # Errors
///
/// Why nothing comes of it, or when a key cannot be read.
fn consigned(
    (apps, kv, quota): (&Apps, &FieldedState, Option<Quota>),
    (tenant, consignment): (Tenant, &Consignment),
    on: (&Committee, Time),
) -> Result<Option<(Command, Author)>, Undone<Disallowed>> {
    if quota.is_none() {
        return Err(unshared().into());
    }
    shared::lasts(kv, tenant)?;
    apps.consigned(kv, (tenant, consignment), on)
}

/// What a shard as [`consigned`] says would have to do for `arrival` in a block
/// of a committee at a time.
///
/// # Errors
///
/// Why it would not take it, or when a key cannot be read.
pub(super) fn awaits(
    held: (&Apps, &FieldedState, Option<Quota>),
    arrival: &Arrival,
    on: (&Committee, Time),
) -> Result<Owed, Undone<Disallowed>> {
    match arrival {
        Arrival::Own(delivery) => {
            held.0.awaits(delivery, on)?;
            Ok(Owed::Something)
        }
        Arrival::Of(tenant, consignment) => {
            let asked = consigned(held, (*tenant, consignment), on);
            Ok(asked?.map_or(Owed::Nothing, |_asked| Owed::Something))
        }
    }
}

/// What becomes on `desk` of `consignment`, an order of so many bytes, a step in
/// putting a version of an app of `tenant`, in a block of a committee at a time.
/// It counts for the space as what one who writes there asks does, but has no
/// receipt: brought again there is nothing left to do.
pub(super) fn consign(
    desk: &mut impl Shares,
    (tenant, consignment, bytes): (Tenant, &Consignment, usize),
    on: (&Committee, Time),
) -> Result<Settled, Fault> {
    let quota = desk.share_of_each();
    let (apps, kv) = desk.parts();
    let asked = consigned((apps, kv, quota), (tenant, consignment), on);
    let (command, by) = match Undone::apart(asked)? {
        Ok(Some(asked)) => asked,
        Ok(None) => return Ok(Settled::Delivered),
        Err(why) => return Ok(Settled::Disallowed(why)),
    };
    let putting = match &command {
        Command::Install(install) => Apps::putting(kv, install, (by, on.1))?,
        Command::Tick | _ => None,
    };
    if let Err(why) = desk.count(&command, bytes)? {
        return Ok(Settled::Disallowed(why));
    }
    let (takes, _) = desk.parts();
    let before = takes.arrivals();
    let whole = match takes.take_in((command, consignment), on.1) {
        Ok(whole) => whole,
        Err(why) => return Ok(Settled::Disallowed(why)),
    };
    let settled = if whole == Command::Tick {
        Settled::Delivered
    } else {
        let applied = match takes.holds_back(&whole) {
            Some(abort) => Some(Applied::Data(Outcome::Aborted(abort))),
            None => desk.change(whole)?,
        };
        if is_made(applied.as_ref()) {
            desk.follow(tenant, putting.as_ref())?;
        } else {
            desk.parts().0.go_back(before);
        }
        applied.map_or(Settled::Exhausted, Settled::Applied)
    };
    desk.burn(tenant)?;
    Ok(settled)
}

/// What puts versions of the apps of spaces that share a shard in place.
pub(super) trait Shares: Puts {
    /// How much each of the spaces may use, if they share the shard.
    fn share_of_each(&self) -> Option<Quota>;

    /// Counts `command`, of so many bytes, for the space that it is of. Why the
    /// space may not have it, if so, is the inner error.
    fn count(&mut self, command: &Command, bytes: usize) -> Result<Result<(), Disallowed>, Fault>;

    /// Goes by what the apps of `tenant` are by now, of which `putting` made the
    /// last.
    fn follow(&mut self, tenant: Tenant, putting: Option<&Putting>) -> Result<(), Fault>;

    /// Counts what the apps of `tenant` burned.
    fn burn(&mut self, tenant: Tenant) -> Result<(), Fault>;

    /// Counts `command`, which `ingress` carries until it expires, against the quota and by
    /// the length in `metered`, if any, for the space of this shard that
    /// it is of. What becomes of one past the quota is the inner error.
    fn charge(
        &mut self,
        ingress: (IngressId, Time),
        metered: Option<(Quota, usize)>,
        command: &Command,
    ) -> Result<Result<(), Settled>, Fault>;

    /// Writes down what the spaces that share the shard used in the
    /// height, and what they hold after it: once, after its commands, and
    /// before each errand among them.
    fn record_used(&mut self) -> Result<(), Fault>;

    /// Writes down by how much what the shard holds for the spaces that
    /// share it grew by what was shown to it.
    fn record_moved(&mut self) -> Result<(), Fault>;
}

impl Shares for Ledger {
    fn share_of_each(&self) -> Option<Quota> {
        self.commands.quota()
    }

    fn count(&mut self, command: &Command, bytes: usize) -> Result<Result<(), Disallowed>, Fault> {
        let Some(quota) = self.commands.quota() else {
            return Ok(Ok(()));
        };
        let of = (self.state.kv(), moment(self.receipts.now()));
        self.spaces.charge(of, (quota, bytes), command)
    }

    fn follow(&mut self, tenant: Tenant, putting: Option<&Putting>) -> Result<(), Fault> {
        let made = self.apps.installed_in(self.state.kv(), (tenant, putting));
        let (batches, remade) = Undone::apart(made)?.unwrap_or_default();
        for batch in batches {
            self.record(batch)?;
        }
        if let Some(remade) = remade {
            self.spaces.remade(remade);
        }
        Ok(())
    }

    fn burn(&mut self, tenant: Tenant) -> Result<(), Fault> {
        let fuel = self.apps.take_owed(&tenant.prefix());
        let Some(quota) = self.commands.quota().filter(|_| fuel != 0) else {
            return Ok(());
        };
        let on = (self.state.kv(), moment(self.receipts.now()));
        self.spaces.burn(on, quota, (tenant, fuel))
    }

    fn charge(
        &mut self,
        (id, expiry): (IngressId, Time),
        metered: Option<(Quota, usize)>,
        command: &Command,
    ) -> Result<Result<(), Settled>, Fault> {
        let Some(metered) = metered else {
            return Ok(Ok(()));
        };
        let on = (self.state.kv(), moment(self.receipts.now()));
        let counted = self.spaces.charge(on, metered, command)?;
        Ok(counted.map_err(|disallowed| {
            self.keep(id, expiry, &Receipt::Data(disallowed.outcome()));
            Settled::Disallowed(disallowed)
        }))
    }

    fn record_used(&mut self) -> Result<(), Fault> {
        let on = (self.state.kv(), moment(self.receipts.now()));
        let batch = self.spaces.used(on, self.commands.quota())?;
        self.record(batch).map(|()| self.spaces.written())
    }

    fn record_moved(&mut self) -> Result<(), Fault> {
        let on = (self.state.kv(), moment(self.receipts.now()));
        let batch = self.spaces.moved(on, self.commands.quota())?;
        self.record(batch).map(|()| self.spaces.written())
    }
}

/// What puts versions of apps in place.
pub(super) trait Puts {
    /// What is kept for the apps, and the state that has them.
    fn parts(&mut self) -> (&mut Apps, &FieldedState);

    /// Applies `command`: `None` when the block has no room for it.
    ///
    /// # Errors
    ///
    /// As for all that applies a command.
    fn change(&mut self, command: Command) -> Result<Option<Applied>, Fault>;
}

impl Puts for Ledger {
    fn parts(&mut self) -> (&mut Apps, &FieldedState) {
        (&mut self.apps, self.state.kv())
    }

    fn change(&mut self, command: Command) -> Result<Option<Applied>, Fault> {
        self.write_tried(command, None)
    }
}

/// What becomes on `desk` of `delivery`, a step in putting a version of an
/// app, at a time in a block of a committee. One that is not
/// put in place, as when its setup fails, changes nothing. So whoever brings it
/// may tell another member too, and learns the same of each.
pub(super) fn place(
    desk: &mut impl Puts,
    delivery: Delivery,
    on: (&Committee, Time),
) -> Result<Settled, Fault> {
    let (apps, now) = desk.parts();
    let before = apps.arrivals();
    let (version, putting) = match version(apps, delivery, on) {
        Ok(version) => version,
        Err(settled) => return Ok(settled),
    };
    let putting = putting.map(|putting| putting.over(Lineups::OfShard(now)));
    let applied = match apps.holds_back(&version) {
        Some(abort) => Some(Applied::Data(Outcome::Aborted(abort))),
        None => put(desk, version)?,
    };
    let (kept, kv) = desk.parts();
    if is_made(applied.as_ref()) {
        kept.installed(kv, putting.as_ref());
    } else {
        kept.go_back(before);
    }
    Ok(applied.map_or(Settled::Exhausted, Settled::Applied))
}

/// The version that `delivery` has the shard put in place in a block of a
/// committee, and what that does.
///
/// # Errors
///
/// What became of it, if it puts none in place.
fn version(
    apps: &mut Apps,
    delivery: Delivery,
    on: (&Committee, Time),
) -> Result<(Command, Option<Putting>), Settled> {
    apps.deliver(delivery, on)
        .map_err(Settled::Disallowed)?
        .ok_or(Settled::Delivered)
}

/// Applies `version`, which puts a version of an app in place. One that stands
/// in for another app and is new here is told what that is told, as it is set
/// up.
fn put(desk: &mut impl Puts, version: Command) -> Result<Option<Applied>, Fault> {
    let (apps, kv) = desk.parts();
    let Some(name) = apps.newly_lent(kv, &version) else {
        return desk.change(version);
    };
    let whose = name.stood_for();
    let told = kv.configs().find(|(app, _)| whose.as_ref() == Some(app));
    let lent = told.map(|(_, config)| config.clone()).unwrap_or_default();
    let tell = |config| {
        let app = name.clone();
        Command::Install(Install::Config { app, config })
    };
    if desk.change(tell(lent))?.is_none() {
        return Ok(None);
    }
    let applied = desk.change(version)?;
    if !is_made(applied.as_ref()) {
        let _told = desk.change(tell(Config::default()))?;
    }
    Ok(applied)
}

/// Whether `applied` is that of a change that was made.
pub(super) const fn is_made(applied: Option<&Applied>) -> bool {
    matches!(applied, Some(Applied::Data(Outcome::Committed(_))))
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

/// What becomes of the succession of another shard that `bytes` hold.
pub(super) fn succeeded(terms: &mut Terms, bytes: &[u8]) -> Settled {
    let mut reader = Reader::new(bytes);
    let succession =
        Succession::decode(&mut reader).and_then(|succession| reader.finish().map(|()| succession));
    succession.map_or(Settled::Garbled, |succession| {
        let succeeded = listing::succeed(terms, &succession);
        succeeded.map_or_else(Settled::Unlisted, Settled::Succeeded)
    })
}
