//! The rules of a shard that many spaces share: each writes its own
//! keys alone, and only those it names may write them.
//!
//! What the shard knows of a tenant is its [`Tenancy`], which it keeps with
//! the tenant's keys, so that it goes where they go.
//! `specs/tenants/tenants.qnt` models them.

pub use self::account::{Account, Credits, Deposit, Prices, Till};
pub use self::arrears::Overdue;
pub use self::errand::Errand;
pub(crate) use self::meter::{Grown, Remade};
pub use self::meter::{Meter, Quota};
pub use self::moves::{Move, Trace};
pub use self::residence::{Awaited, Bygone, Leaving, Residence, Testimony};
pub use self::roll::Roll;
pub use self::standing::Standing;
pub use self::strain::{Burden, Strain};
pub use self::tenant::Tenant;
pub use self::usage::{Stored, Usage};

mod account;
mod arrears;
mod errand;
#[cfg(test)]
mod housed;
mod meter;
mod moves;
mod residence;
mod roll;
mod standing;
mod strain;
mod tenant;
pub(crate) mod timetable;
mod usage;

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::Principal;
use oleaph_shard::ShardId;
use oleaph_storage::{
    Command, Deadline, FieldedState, Install, Mailed, Posting, Prefix, Span, WriteBatch,
};

#[cfg(doc)]
use super::makeup::Makeup;
use super::{Disallowed, Payload, Proofs, Reaps, Rules, Sight, calls};
use crate::rejection::{Faulty as _, Undone};
use crate::view::Time;
use crate::wire::{put_count, put_principal, read_count, read_principal};

/// The second of a shard's clock that `now` is in.
#[must_use]
pub const fn second_of(now: Deadline) -> u64 {
    Time::at(now).second()
}

/// What a shard keeps of one of the spaces that share it.
///
/// It encodes as the count of its writers, `u32`, then each, in order, then
/// its [`Usage`], then its [`Account`], then its [`Standing`], then its
/// [`Trace`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tenancy {
    writers: BTreeSet<Principal>,
    usage: Usage,
    account: Account,
    standing: Standing,
    trace: Trace,
}

impl Tenancy {
    /// The tenancy of a space that `writers` alone may write to.
    #[must_use]
    pub fn new(writers: impl IntoIterator<Item = Principal>) -> Self {
        Self {
            writers: writers.into_iter().collect(),
            usage: Usage::default(),
            account: Account::default(),
            standing: Standing::default(),
            trace: Trace::default(),
        }
    }

    /// The same, opened in `second` of the directory's clock: from then on it
    /// pays for itself, and for what it holds.
    #[must_use]
    pub fn opened(self, second: u64) -> Self {
        Self {
            usage: Usage::opened(second),
            ..self
        }
    }

    /// Who may write to it, in order.
    pub fn writers(&self) -> impl Iterator<Item = Principal> + '_ {
        self.writers.iter().copied()
    }

    /// Whether `writer` may write to it, and read it as a guest.
    #[must_use]
    pub fn admits(&self, writer: Principal) -> bool {
        self.writers.contains(&writer)
    }

    /// What it used of the shard.
    #[must_use]
    pub const fn usage(&self) -> Usage {
        self.usage
    }

    /// What was paid for it, and what it cost.
    #[must_use]
    pub const fn account(&self) -> Account {
        self.account
    }

    /// How it stands with its shard.
    #[must_use]
    pub const fn standing(&self) -> Standing {
        self.standing
    }

    /// The shards it left lately.
    #[must_use]
    pub const fn trace(&self) -> &Trace {
        &self.trace
    }

    /// From when on, by the clock of its shard, it was there for sure.
    fn since(&self) -> Option<Deadline> {
        self.trace.since()
    }

    /// The same, once it went from one shard to another, `from` the first to
    /// the second, in `second`.
    fn moved(self, from: (ShardId, ShardId), second: u64) -> Self {
        let trace = self.trace.on(from, second);
        Self { trace, ..self }
    }

    /// The same, once it holds from `second` on what it once `stored`, in place
    /// of what it holds, and was billed for that at `prices`.
    fn holding(self, stored: Stored, prices: Option<Prices>, second: u64) -> Self {
        let (usage, account) = (self.usage, self.account);
        let billed = |at| account.held(at, usage.stored(), second);
        Self {
            usage: usage.holding(stored, second),
            account: prices.map_or(account, billed),
            ..self
        }
    }

    /// What it has left in `second` of its shard's clock, at `prices`.
    #[must_use]
    pub fn left(&self, prices: Prices, second: u64) -> Credits {
        let stored = self.usage.stored();
        self.account.held(prices, stored, second).left()
    }

    /// For how long after `second` it may write at `prices`, if it does not
    /// and nothing more is paid: until it has no more left than it keeps
    /// aside. `None` when what it holds costs nothing.
    #[must_use]
    pub fn lasts(&self, prices: Prices, second: u64) -> Option<Duration> {
        let bytes = self.usage.stored().bytes();
        let spare = self.left(prices, second).minus(prices.reserve(bytes));
        prices.lasts(spare, bytes).map(Duration::from_secs)
    }

    /// Whether it holds in `second` what nothing is left to pay for, at
    /// `prices`.
    fn owes(&self, prices: Prices, second: u64) -> bool {
        let left = self.left(prices, second);
        prices.lasts(left, self.usage.stored().bytes()) == Some(0)
    }

    /// How it stands from `second` on, if that is worse than what is written
    /// down of it, where it pays at `till`.
    fn falls(&self, till: Till, second: u64) -> Option<Standing> {
        let grace = till.grace()?;
        if !self.owes(till.prices(), second) {
            return None;
        }
        match self.standing {
            Standing::Good => Some(Standing::Owing(second)),
            Standing::Owing(since) => {
                (second >= since.saturating_add(grace)).then_some(Standing::Ended)
            }
            Standing::Ended => None,
        }
    }

    /// The same, once it stands so.
    fn standing_as(self, standing: Standing) -> Self {
        Self { standing, ..self }
    }

    /// The same, once it used `usage`, and was billed as `billed` is.
    fn having_used(self, usage: Usage, billed: Account) -> Self {
        Self {
            usage,
            account: self.account.billed_as(billed),
            ..self
        }
    }

    /// The same, once `paid` was paid for it in all, by `second`, at `prices`:
    /// it stands well again if it owes nothing after. `None` if that much was
    /// paid before.
    fn having_paid(self, paid: Credits, (prices, second): (Prices, u64)) -> Option<Self> {
        let account = self.account.having_paid(paid)?;
        let after = Self { account, ..self };
        Some(if after.owes(prices, second) {
            after
        } else {
            after.standing_as(Standing::Good)
        })
    }

    /// Writes it as its record holds it.
    ///
    /// # Errors
    ///
    /// When `out` fails, or it has more writers than a `u32` counts.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_count(out, self.writers.len())?;
        self.writers()
            .try_for_each(|writer| put_principal(out, writer))?;
        self.usage.encode(out)?;
        self.account.encode(out)?;
        self.standing.encode(out)?;
        self.trace.encode(out)
    }

    /// Reads what [`Tenancy::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end early, a writer does not parse, or they are not in
    /// order, each once.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut writers = BTreeSet::new();
        for _ in 0..read_count(reader)? {
            let writer = read_principal(reader)?;
            if writers.last().is_some_and(|last| *last >= writer) {
                return Err(DecodeError::Invalid);
            }
            let _new = writers.insert(writer);
        }
        Ok(Self {
            writers,
            usage: Usage::decode(reader)?,
            account: Account::decode(reader)?,
            standing: Standing::decode(reader)?,
            trace: Trace::decode(reader)?,
        })
    }
}

/// The rules of a shard that many spaces share.
///
/// A command is a [`Command`] as it encodes, and reads and writes the keys
/// of one [`Tenant`] alone, under the keys the shard holds them by: so its
/// signature covers which tenant it is for, and it does nothing to another.
/// Or it installs an app of one, which its writers do, or calls one, which
/// anyone may: the app says what it lets whom do.
///
/// What the spaces use counts against a [`Quota`], so that a busy one
/// leaves the others their shares, and one that holds much leaves them
/// room: a command past it changes nothing. If the shard has a [`Till`],
/// they pay for it too, and its cashier signs what they paid: a [`Deposit`].
/// If that says so, one that holds what nobody pays for is erased in the end,
/// as whoever likes has the shard see to: a [`Overdue`]. Anyone may have it
/// remove values that expired, too, of any number of them: [`Reaps`].
///
/// An empty command that comes with a proof of the shard's next [`Errand`],
/// as the directory of spaces holds it, runs a step of that errand.
/// Anyone may bring one. A command that is the [number](Tenant::landing) of
/// a space on its way to the shard, with a proof of the next
/// [chunk](Awaited::chunk) of it, brings that: anyone's to send, too. So is
/// the number of one that [leaves](Leaving) the shard, with a proof that the
/// other shard has nearly all of it: the shard lets it go then. The parts of
/// the bodies of its apps go before what names them ([`Makeup`]): anyone brings
/// each with a proof that the giver's apps are made of it. One that is brought
/// back [as it was](Bygone) begins with a [`Testimony`], anyone's too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shared {
    directory: ShardId,
    quota: Quota,
    till: Option<Till>,
}

impl Shared {
    /// The rules of a shard whose errands the shard `directory` gives, on
    /// [`Quota::DEFAULT`].
    #[must_use]
    pub const fn new(directory: ShardId) -> Self {
        Self {
            directory,
            quota: Quota::DEFAULT,
            till: None,
        }
    }

    /// The same, on `quota`.
    #[must_use]
    pub const fn on(self, quota: Quota) -> Self {
        Self { quota, ..self }
    }

    /// The same, where the spaces pay at `till`.
    #[must_use]
    pub const fn paid_at(self, till: Till) -> Self {
        Self {
            till: Some(till),
            ..self
        }
    }

    /// Where the spaces pay for the shard, if they do.
    #[must_use]
    pub const fn till(self) -> Option<Till> {
        self.till
    }

    /// The shard that gives its errands.
    #[must_use]
    pub const fn directory(self) -> ShardId {
        self.directory
    }

    /// Which spaces of the shard whose state is `kv` a [`Overdue`] changes at
    /// `now`: of `most` of them at most, others each `turn`, so that one turn
    /// costs no more on a shard that has many.
    ///
    /// # Errors
    ///
    /// When `kv` cannot be read, or a record does not read.
    pub fn overdue(
        self,
        kv: &FieldedState,
        now: Deadline,
        (turn, most): (u64, u32),
    ) -> Result<Vec<Tenant>, Undone<Disallowed>> {
        let erases = self.till.filter(|till| till.grace().is_some());
        erases.map_or_else(
            || Ok(Vec::new()),
            |till| arrears::overdue(kv, (till, now), (turn, most)),
        )
    }

    /// What `deposit`, which `sender` signed, does to `kv` at `now`.
    fn deposit(
        self,
        kv: &FieldedState,
        (sender, now): (Principal, Deadline),
        deposit: Deposit,
    ) -> Result<Command, Undone<Disallowed>> {
        let tenant = deposit.tenant();
        let Some(till) = self.till.filter(|till| till.cashier() == sender) else {
            let why = format_args!("{sender} is not whom the shard's spaces pay");
            return Err(Disallowed::new(why).into());
        };
        let away = || Disallowed::new(format_args!("{tenant} is not on the shard"));
        let residence = Residence::of(kv, tenant)?.ok_or_else(away)?;
        let tenancy = residence.there().ok_or_else(away)?.clone();
        lasting(&tenancy, tenant)?;
        let tenancy = tenancy
            .having_paid(deposit.paid(), (till.prices(), second_of(now)))
            .ok_or_else(|| Disallowed::new(format_args!("as much was paid for {tenant} before")))?;
        let batch = residence.keeping(tenancy).put(tenant, WriteBatch::new())?;
        Ok(Command::Kv(batch))
    }
}

/// What `kv` keeps of `tenant`, which is there.
fn here(kv: &FieldedState, tenant: Tenant) -> Result<Tenancy, Undone<Disallowed>> {
    let tenancy = Residence::tenancy(kv, tenant)?;
    let away = || Disallowed::new(format_args!("{tenant} is not on the shard")).into();
    tenancy.ok_or_else(away)
}

/// That `tenant`, of `tenancy`, did not end.
fn lasting(tenancy: &Tenancy, tenant: Tenant) -> Result<(), Disallowed> {
    match tenancy.standing() {
        Standing::Good | Standing::Owing(_) => Ok(()),
        Standing::Ended => Err(Disallowed::unpaid(format_args!(
            "{tenant} was not paid for, and is being erased"
        ))),
    }
}

/// That `tenant` is on the shard whose state is `kv`, and did not end.
///
/// # Errors
///
/// Why it may use nothing there, or when `kv` cannot be read.
pub(crate) fn lasts(kv: &FieldedState, tenant: Tenant) -> Result<(), Undone<Disallowed>> {
    Ok(lasting(&here(kv, tenant)?, tenant)?)
}

impl Rules for Shared {
    fn read(
        &self,
        kv: &FieldedState,
        (sender, now): (Principal, Deadline),
        command: Payload<'_>,
    ) -> Result<Command, Undone<Disallowed>> {
        if let Some(deposit) = Deposit::from_bytes(command.bytes()) {
            return self.deposit(kv, (sender, now), deposit);
        }
        if let Some(due) = Overdue::from_bytes(command.bytes()) {
            let till = self
                .till
                .ok_or_else(|| Disallowed::new("the shard's spaces do not pay for it"))?;
            return due.read(kv, till, now);
        }
        let command = command
            .command()
            .map_err(|error| Disallowed::new(format_args!("no command: {error}")))?;
        if let Some(tenants) = Tenant::reaped(&command) {
            // One on its way holds what it did until it is there.
            for tenant in tenants {
                let _there = here(kv, tenant)?;
            }
            return Ok(command);
        }
        let tenant = Tenant::of(&command)
            .ok_or_else(|| Disallowed::new("it is not of the keys of one space"))?;
        let tenancy = here(kv, tenant)?;
        lasting(&tenancy, tenant)?;
        if matches!(command, Command::Call(_)) {
            // An app asks who calls it, if it is to matter.
            return Ok(command);
        }
        if let Command::Mailed(mailed) = command {
            return mailed_within(kv, (&tenant.prefix(), sender), (mailed, now));
        }
        if !tenancy.admits(sender) {
            return Err(Disallowed::new(format_args!("{sender} may not write to {tenant}")).into());
        }
        if let Command::Install(Install::Within { area, install }) = command {
            let install = Box::new(calls::install_within(*install)?);
            return Ok(Command::Install(Install::Within { area, install }));
        }
        if !kv.lets(&tenant.prefix(), &command).faulty()? {
            let why = format_args!("only the calls of an app write its keys in {tenant}");
            return Err(Disallowed::new(why).into());
        }
        Ok(command)
    }

    fn shown(
        &self,
        kv: &FieldedState,
        proofs: &Proofs<'_>,
        command: &[u8],
    ) -> Result<Command, Undone<Disallowed>> {
        if !command.is_empty() {
            if let Some(tenant) = Tenant::landed(command) {
                let prices = self.till.map(Till::prices);
                return residence::go_on(kv, proofs, (tenant, prices));
            }
            if let Some(testimony) = Testimony::from_bytes(command) {
                return residence::recall(kv, proofs, &testimony);
            }
            if let Ok(Command::Install(Install::Within { area, install })) =
                Command::decode(proofs.level(), command)
                && let Install::Part(packed) = *install
            {
                return residence::part(kv, proofs, (area, packed));
            }
            return Err(Disallowed::new("an errand comes with no command of its own").into());
        }
        let place = Errand::ran(kv)?;
        let shown = proofs.value(self.directory, &Errand::key(proofs.here(), place));
        let bytes =
            shown.ok_or_else(|| Disallowed::new(format_args!("no proof shows errand {place}")))?;
        let mut reader = Reader::new(&bytes);
        let errand = Errand::decode(&mut reader)
            .and_then(|errand| reader.finish().map(|()| errand))
            .map_err(|_| Disallowed::new(format_args!("errand {place} is garbled")))?;
        errand.step(kv)
    }

    /// What a space holds, its writers read, wherever it is on its way to: what
    /// came of it so far, and what the shard keeps of it once it gave it away,
    /// too. What its apps ask of a daemon that it lets in, that one reads. Whom
    /// they pay reads the record alone, which says what was paid. How many
    /// errands the shard ran tells of no space: whoever opens one looks there.
    fn shows(
        &self,
        kv: &FieldedState,
        guest: Option<Principal>,
        spans: &[Span],
    ) -> Result<(), Undone<Disallowed>> {
        let ran = Span::only(tenant::ERRANDS_RAN);
        let spans = spans.iter().filter(|span| **span != ran);
        spans.into_iter().try_for_each(|span| {
            let tenant =
                Tenant::spanning(span).ok_or_else(|| Disallowed::new("it is not of one space"))?;
            let guest = guest.ok_or_else(|| Disallowed::new("the guest did not say who it is"))?;
            let pays = |till: Till| till.cashier() == guest;
            if self.till.is_some_and(pays) && *span == Span::only(&tenant.record()) {
                return Ok(());
            }
            let residence = Residence::of(kv, tenant)?;
            let tenancy = residence.as_ref().and_then(Residence::whose);
            if tenancy.is_some_and(|tenancy| tenancy.admits(guest)) {
                return Ok(());
            }
            if reads(kv, (&tenant.prefix(), guest), span)? {
                return Ok(());
            }
            Err(Disallowed::new(format_args!("{guest} may not read {tenant}")).into())
        })
    }

    fn quota(&self) -> Option<Quota> {
        let priced = |till: Till| self.quota.priced(till.prices());
        Some(self.till.map_or(self.quota, priced))
    }

    /// Who may write to a space, as its record says, and which apps are
    /// installed there: no write of a [`Tenant`]'s reaches either. A [`Deposit`]
    /// and a [`Overdue`] are read by what was paid before them, and what came of
    /// a mail by whether an app awaits it still.
    fn sight(&self, command: &[u8]) -> Sight {
        if Deposit::from_bytes(command).is_some()
            || Overdue::from_bytes(command).is_some()
            || Command::says_mailed(command)
        {
            Sight::Whole
        } else {
            Sight::Apart
        }
    }
}

/// What came at `now` of a mail that an app of `area` sent, if `kv` awaits it and
/// `sender` is the daemon it was for: the change of the keys of `area` that has
/// its handler told.
fn mailed_within(
    kv: &FieldedState,
    (area, sender): (&Prefix, Principal),
    (mailed, now): (Mailed, Deadline),
) -> Result<Command, Undone<Disallowed>> {
    let apps = kv.installed(area).faulty()?;
    let mut daemons = apps.outsiders().signing_as(sender).peekable();
    if daemons.peek().is_none() {
        return Err(Disallowed::new(calls::NOT_LET_IN).into());
    }
    for daemon in daemons {
        let told = kv
            .mailed_within((area, daemon), mailed.clone(), now)
            .faulty()?;
        let told = told.map_err(|_too_long| Disallowed::new("the answer is too long to keep"))?;
        if let Some(told) = told {
            return Ok(Command::Kv(told));
        }
    }
    Err(Disallowed::unawaited(calls::UNAWAITED).into())
}

/// Whether `reader` is the daemon that alone the mails are for that `span`
/// holds, one of the keys of `area`, and the space lets it in.
fn reads(
    kv: &FieldedState,
    (area, reader): (&Prefix, Principal),
    span: &Span,
) -> Result<bool, Undone<Disallowed>> {
    let Some(daemon) = area.within(span).as_ref().and_then(Posting::reader) else {
        return Ok(false);
    };
    Ok(kv.installed(area).faulty()?.outsiders().principal(&daemon) == Some(reader))
}

#[cfg(test)]
mod tests {
    use crate::replica::Payload;
    use oleaph_levels::Level;
    use std::sync::Arc;

    use oleaph_codec::Reader;
    use oleaph_crypto::{Algorithm, Chain, Delegation, Principal, SignedDelegation, SigningKey};
    use oleaph_shard::{ShardId, ShardState};
    use oleaph_storage::{
        Barred, Command, Deadline, End, FieldedState, KvOp, KvState, Outcome, Span, Version,
        WriteBatch,
    };
    use proptest::prelude::*;

    use super::{
        Credits, Deposit, Errand, Prices, Quota, Residence, Shared, Tenancy, Tenant, Till,
    };
    use crate::Docket;
    use crate::fixture::{Tick, caller, ingress, kept, order, vouchers};
    use crate::order::SignedIngress;
    use crate::rejection::Undone;
    use crate::replica::rules::fixture::{apply, proving, side, vouched};
    use crate::replica::{Grounds, Ledger, Rehearsing, Rules as _, Settled, Tries};
    use crate::view::Time;

    /// The rules of a shard whose errands shard 2 gives.
    const RULES: Shared = Shared::new(ShardId::new(2));
    const SHOP: Tenant = Tenant::new(7);
    const GAME: Tenant = Tenant::new(8);
    /// A second, on a ledger's clock.
    const SECOND: u64 = 1_000_000_000;

    fn principal(name: &str) -> Principal {
        Principal::from_bytes(name.as_bytes()).unwrap()
    }

    fn encoded(tenancy: &Tenancy) -> Vec<u8> {
        let mut out = Vec::new();
        tenancy.encode(&mut out).unwrap();
        out
    }

    /// The record of a space opened with `tenancy`.
    fn record(tenancy: Tenancy) -> Vec<u8> {
        let batch = Residence::opened(tenancy).put(SHOP, WriteBatch::new());
        match batch.unwrap().ops() {
            [KvOp::Put { value, .. }] => value.clone(),
            other => panic!("{other:?}"),
        }
    }

    /// A shard that `SHOP`, which ann writes to, and `GAME`, which bob
    /// does, share.
    fn shard() -> FieldedState {
        let of = |name| record(Tenancy::new([principal(name)]));
        let records = WriteBatch::new()
            .put(SHOP.record(), of("ann"))
            .put(GAME.record(), of("bob"));
        let mut kv = FieldedState::default();
        let _outcome = kv.apply(Version::new(1), Command::Kv(records)).unwrap();
        kv
    }

    /// Why the shard refuses a write of `key` by `name`; nothing when it
    /// takes it as it is.
    fn refusal(kv: &FieldedState, name: &str, key: Vec<u8>) -> String {
        let command = Command::Kv(WriteBatch::new().put(key, "v"));
        let bytes = command.clone().encode().unwrap().payload().to_vec();
        match RULES.read(
            kv,
            (principal(name), Deadline::ZERO),
            Payload::new(Level::FIRST, &bytes),
        ) {
            Ok(read) => {
                assert_eq!(read, command, "as it is");
                String::new()
            }
            Err(Undone::Refused(why)) => why.to_string(),
            Err(Undone::Fault(fault)) => panic!("{fault}"),
        }
    }

    #[test]
    fn a_tenants_writers_write_to_it_alone() {
        let kv = shard();
        assert_eq!(refusal(&kv, "ann", SHOP.key(b"a")), "", "her own");
        assert_eq!(refusal(&kv, "bob", GAME.key(b"a")), "", "his own");
        for name in ["bob", "eve"] {
            let refused = refusal(&kv, name, SHOP.key(b"a"));
            assert!(refused.contains("may not write to t7"), "{refused}");
        }
    }

    /// All that lies from `start` up to `end`.
    fn between(start: Vec<u8>, end: Vec<u8>) -> Span {
        Span::new(start, End::Before(end)).unwrap()
    }

    /// Whether the shard of `rules` shows the guest `name` what it holds of
    /// `spans`.
    fn shown(rules: Shared, kv: &FieldedState, name: Option<&str>, spans: &[Span]) -> bool {
        match rules.shows(kv, name.map(principal), spans) {
            Ok(()) => true,
            Err(Undone::Refused(_)) => false,
            Err(Undone::Fault(fault)) => panic!("{fault}"),
        }
    }

    //= docs/shared-shards.md#set-it-up
    //# Such a guest can read the directory, and open, read and write a space
    //# of its own, and nothing else.
    #[test]
    fn a_guest_reads_the_spaces_it_writes_to_alone() {
        let kv = shard();
        let shows = |name, spans: &[Span]| shown(RULES, &kv, name, spans);
        let [shop, game] = [SHOP, GAME].map(|tenant| Span::only(&tenant.key(b"a")));
        let whole = [
            between(SHOP.record(), [SHOP.fence(), vec![0]].concat()),
            between(SHOP.key(b""), SHOP.fence()),
            Span::only(&SHOP.record()),
        ];
        for span in whole.iter().chain([&shop]) {
            let span = std::slice::from_ref(span);
            assert!(shows(Some("ann"), span), "{span:?}");
            assert!(!shows(Some("bob"), span), "{span:?}");
            assert!(!shows(None, span), "{span:?}");
        }
        assert!(!shows(Some("ann"), &[shop.clone(), game]), "one is his");
        let past = between(SHOP.record(), GAME.key(b""));
        assert!(!shows(Some("ann"), &[past]), "his record");
        assert!(!shows(Some("ann"), &[Span::FULL]), "everyone's");
        let none = Span::only(&Tenant::new(9).record());
        assert!(!shows(Some("ann"), &[none]), "not there");

        // How many errands ran is no one's, and the errands' own neighbours
        // are the shard's.
        let ran = Span::only(Errand::COUNT);
        assert!(shows(None, std::slice::from_ref(&ran)));
        assert!(shows(Some("ann"), &[ran, shop]));
        let near = between(Errand::COUNT.to_vec(), SHOP.record());
        assert!(!shows(Some("ann"), &[near]), "more than the count");
    }

    #[test]
    fn the_cashier_reads_what_was_paid_and_no_more() {
        let kv = shard();
        let rules = RULES.paid_at(Till::new(principal("cat"), Prices::new(1, 0, 1)));
        let record = [Span::only(&SHOP.record())];
        assert!(shown(rules, &kv, Some("cat"), &record));
        assert!(!shown(rules, &kv, Some("bob"), &record));
        for more in [
            between(SHOP.record(), SHOP.key(b"a")),
            Span::only(&SHOP.key(b"a")),
        ] {
            assert!(!shown(rules, &kv, Some("cat"), &[more]));
        }
    }

    #[test]
    fn a_ledger_shows_a_guest_what_is_its_own_for_as_long_as_its_chain_says() {
        let key = caller();
        let kept = Tenancy::new([Principal::of(&key.verifying_key())]);
        let kept = WriteBatch::new().put(SHOP.record(), record(kept));
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), Command::Kv(kept)).unwrap();
        let plain = Ledger::new(state.clone());
        let ledger = Ledger::new(state).ruled(Arc::new(RULES));
        let session = SigningKey::from_seed(Algorithm::MlDsa65, [77; 32]).verifying_key();
        let chain = |by: &SigningKey| {
            let given = Delegation::new(session.clone(), SECOND);
            Chain::new(
                by.verifying_key(),
                vec![SignedDelegation::sign(&key, given)],
            )
        };
        let spans = [between(SHOP.key(b""), SHOP.fence())];
        let shows = |by: &Ledger, showed: Option<&Chain>, now| {
            by.shows(showed, Time::new(now), &spans).is_ok()
        };
        let own = chain(&key);
        assert!(shows(&ledger, Some(&own), SECOND - 1));
        assert!(!shows(&ledger, Some(&own), SECOND + 1), "it ended");
        assert!(!shows(&ledger, None, 0), "who asks?");
        let other = SigningKey::from_seed(Algorithm::MlDsa65, [78; 32]);
        assert!(!shows(&ledger, Some(&chain(&other)), 0), "forged");
        assert!(
            !shows(&plain, Some(&own), 0),
            "a shard shows no guest a thing"
        );
    }

    #[test]
    fn no_one_writes_what_is_the_shards() {
        let kv = shard();
        for key in [SHOP.record(), SHOP.fence(), b"plain".to_vec()] {
            let refused = refusal(&kv, "ann", key);
            assert!(refused.contains("keys of one space"), "{refused}");
        }
        let tick = Command::Tick.encode().unwrap().payload().to_vec();
        assert!(
            RULES
                .read(
                    &kv,
                    (principal("ann"), Deadline::ZERO),
                    Payload::new(Level::FIRST, &tick)
                )
                .is_err(),
            "tick"
        );
        assert!(
            RULES
                .read(
                    &kv,
                    (principal("ann"), Deadline::ZERO),
                    Payload::new(Level::FIRST, b"?")
                )
                .is_err(),
            "garbled"
        );
    }

    #[test]
    fn no_one_writes_to_a_space_that_is_not_there() {
        let refused = refusal(&shard(), "ann", Tenant::new(9).key(b"a"));
        assert!(refused.contains("t9 is not on the shard"), "{refused}");
    }

    #[test]
    fn a_garbled_record_lets_no_one_write() {
        let mut kv = shard();
        let mut long = record(Tenancy::new([principal("ann")]));
        long.push(0);
        let batch = WriteBatch::new().put(SHOP.record(), long);
        let _outcome = kv.apply(Version::new(2), Command::Kv(batch)).unwrap();
        let refused = refusal(&kv, "ann", SHOP.key(b"a"));
        assert!(refused.contains("garbled"), "{refused}");
    }

    #[test]
    fn writers_out_of_order_or_twice_do_not_decode() {
        let [ann, bob] = ["ann", "bob"].map(|name| encoded(&Tenancy::new([principal(name)])));
        // The count, then a writer each.
        for pair in [[&bob, &ann], [&ann, &ann]] {
            let writers = pair.map(|one| &one[4..]).concat();
            let bytes = [2_u32.to_le_bytes().as_slice(), &writers].concat();
            assert!(Tenancy::decode(&mut Reader::new(&bytes)).is_err());
        }
    }

    #[test]
    fn a_ledger_applies_only_what_the_tenants_writer_signed() {
        let caller = Principal::of(&caller().verifying_key());
        let records = WriteBatch::new()
            .put(SHOP.record(), record(Tenancy::new([caller])))
            .put(GAME.record(), record(Tenancy::new([principal("bob")])));
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), Command::Kv(records)).unwrap();
        let mut ledger = Ledger::new(state).ruled(Arc::new(RULES));
        let write = |tenant: Tenant| {
            let batch = WriteBatch::new().put(tenant.key(b"a"), "v");
            let command = Command::Kv(batch).encode().unwrap();
            order(&ingress(5, 0, command.payload().to_vec()))
        };
        let block = Tick::at(Time::ZERO, vec![write(SHOP), write(GAME)]);
        let settled = ledger.apply(&block, &vouchers());
        assert!(
            matches!(
                settled.as_slice(),
                [Settled::Applied(_), Settled::Disallowed(_)]
            ),
            "{settled:?}"
        );
        let held = |tenant: Tenant| ledger.kv().get(&tenant.key(b"a")).unwrap().is_some();
        assert_eq!((held(SHOP), held(GAME)), (true, false), "applied");
    }

    //= docs/shared-shards.md#charge-for-it
    //# Only that principal can tell the shard what was paid.
    #[test]
    fn a_ledger_takes_what_was_paid_from_the_cashier_alone() {
        let caller = Principal::of(&caller().verifying_key());
        let shop = record(Tenancy::new([caller]));
        let kept = WriteBatch::new().put(SHOP.record(), shop);
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), Command::Kv(kept)).unwrap();
        let prices = Prices::new(1, 1, 1);
        let at = |cashier| RULES.paid_at(Till::new(cashier, prices));
        assert_eq!(at(caller).till().map(Till::cashier), Some(caller));
        let block = |commands: &[Vec<u8>]| {
            let orders = (0..).zip(commands);
            let orders = orders.map(|(nonce, bytes)| order(&ingress(5, nonce, bytes.clone())));
            Tick::at(Time::ZERO, orders.collect())
        };
        let paid = |tenant, paid| Deposit::new(tenant, Credits::new(paid)).to_bytes();
        let orders = [paid(SHOP, 9), paid(SHOP, 4), paid(GAME, 9), paid(SHOP, 12)];
        // One by one, though all are of keys alone.
        let mut ledger = Ledger::new(state.clone()).ruled(Arc::new(at(caller)));
        let settled = ledger.apply(&block(&orders), &vouchers());
        let taken = settled.iter().map(|one| matches!(one, Settled::Applied(_)));
        assert_eq!(taken.collect::<Vec<_>>(), [true, false, false, true]);
        let now = Residence::tenancy(ledger.kv(), SHOP).unwrap().unwrap();
        assert_eq!(now.account().paid(), Credits::new(12));
        assert!(now.admits(caller), "it is whose it was");

        // Another shard's cashier, and one whose spaces do not pay.
        for rules in [at(principal("ann")), RULES] {
            let mut other = Ledger::new(state.clone()).ruled(Arc::new(rules));
            let refused = other.apply(&block(&orders[..1]), &vouchers());
            assert!(
                matches!(refused[..], [Settled::Disallowed(_)]),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn a_ledger_takes_writes_that_were_paid_for() {
        let caller = Principal::of(&caller().verifying_key());
        let kept = WriteBatch::new().put(SHOP.record(), record(Tenancy::new([caller])));
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), Command::Kv(kept)).unwrap();
        let rules = RULES.paid_at(Till::new(caller, Prices::new(1, 0, 1)));
        let mut ledger = Ledger::new(state).ruled(Arc::new(rules));
        let write = Command::Kv(WriteBatch::new().put(SHOP.key(b"a"), "v"));
        let write = write.encode().unwrap().payload().to_vec();
        let deposit = Deposit::new(SHOP, Credits::new(1)).to_bytes();
        let mut nonces = 0..;
        let mut settles = |command: &[u8]| {
            let ingress = ingress(5, nonces.next().unwrap(), command.to_vec());
            let block = Tick::at(Time::ZERO, vec![order(&ingress)]);
            refused_with(&ledger.apply(&block, &vouchers())[0])
        };
        let unpaid = Some(Outcome::Aborted(Barred::Unpaid.into()));
        let steps = [
            (&write, unpaid.clone()),
            (&deposit, None),
            (&write, None),
            (&write, unpaid),
        ];
        for (command, wanted) in steps {
            assert_eq!(settles(command), wanted);
        }
    }

    /// What the sender of a refused write is told.
    fn refused_with(settled: &Settled) -> Option<Outcome> {
        if let Settled::Disallowed(why) = settled {
            Some(why.outcome())
        } else {
            None
        }
    }

    #[test]
    fn a_ledger_counts_what_a_tenant_uses_from_height_to_height() {
        let caller = Principal::of(&caller().verifying_key());
        let record = WriteBatch::new().put(SHOP.record(), record(Tenancy::new([caller])));
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), Command::Kv(record)).unwrap();
        // Two writes this short in a second, and none past them.
        let rules = RULES.on(Quota::new(2, 0));
        let mut ledger = Ledger::new(state).ruled(Arc::new(rules));
        let mut nonces = 0..;
        // How many writes of `count` at `second` the shard takes.
        let mut takes = |second: u64, count: usize| {
            let writes = nonces.by_ref().take(count).map(|nonce| {
                let batch = WriteBatch::new().put(SHOP.key(b"a"), "v");
                let command = Command::Kv(batch).encode().unwrap();
                order(&ingress(2 * SECOND, nonce, command.payload().to_vec()))
            });
            let block = Tick::at(Time::new(second * SECOND), writes.collect());
            let copy = Rehearsing::of(&ledger).unwrap();
            let dockets: Vec<Docket> = block.commands().map(Docket::from).collect();
            let ran = copy.run(
                (block.time(), dockets.iter().collect()),
                &vouchers(),
                (Tries::default(), None),
            );
            let mut other = ledger.clone();
            let mut watching = ledger.clone().watching(Time::new(u64::MAX));
            let settled = ledger.apply(&block, &vouchers());
            assert_eq!(watching.apply(&block, &vouchers()), settled, "one by one");
            let (ran, _none) = ran.unwrap();
            let foretold = ran.adopted_by(&mut other).unwrap();
            assert_eq!(foretold.as_ref(), Some(&settled), "as a copy of it says");
            other.name().unwrap();
            assert!(other == ledger, "a copy counts the same");
            let refused: Vec<_> = settled.iter().filter_map(refused_with).collect();
            let spent = Outcome::Aborted(Barred::Spent.into());
            assert!(refused.iter().all(|why| *why == spent), "{refused:?}");
            count - refused.len()
        };
        assert_eq!(takes(0, 1), 1, "the first");
        assert_eq!(takes(0, 2), 1, "one more, a height later");
        assert_eq!(takes(0, 1), 0, "none in that second");
        assert_eq!(takes(1, 3), 2, "its share of the next");
    }

    #[test]
    fn a_ledger_counts_what_a_tenant_holds_and_for_how_long() {
        let caller = Principal::of(&caller().verifying_key());
        let record = WriteBatch::new().put(SHOP.record(), record(Tenancy::new([caller])));
        let mut state = ShardState::default();
        let _applied = state.apply(Version::new(1), Command::Kv(record)).unwrap();
        let mut ledger = Ledger::new(state).ruled(Arc::new(RULES));
        let mut nonces = 0..;
        // What SHOP holds once `writes` ran at `second`.
        let mut holds = |second: u64, writes: Vec<WriteBatch>| {
            let orders = writes
                .into_iter()
                .zip(nonces.by_ref())
                .map(|(batch, nonce)| {
                    let command = Command::Kv(batch).encode().unwrap();
                    order(&ingress(9 * SECOND, nonce, command.payload().to_vec()))
                });
            let block = Tick::at(Time::new(second * SECOND), orders.collect());
            let settled = ledger.apply(&block, &vouchers());
            assert!(
                settled
                    .iter()
                    .all(|each| matches!(each, Settled::Applied(_)))
            );
            Residence::tenancy(ledger.kv(), SHOP)
                .unwrap()
                .unwrap()
                .usage()
                .stored()
        };
        let put = |key: &[u8], value: &str| WriteBatch::new().put(SHOP.key(key), value);
        // A value is kept with a byte that says how long it lives, and its
        // key with nine that say whose it is.
        let first = holds(
            1,
            vec![put(b"a", "12345"), put(b"bb", "1"), put(b"a", "123")],
        );
        assert_eq!(first.bytes(), (10 + 4) + (11 + 2));
        let gone = WriteBatch::new().delete(SHOP.key(b"bb"));
        let second = holds(3, vec![gone.clone(), gone]);
        assert_eq!((second.bytes(), second.held(3)), (14, 2 * 27));
        assert_eq!(holds(4, Vec::new()), second, "nobody wrote");
        assert_eq!(second.held(5), 2 * 27 + 2 * 14);
    }

    #[test]
    fn a_space_opened_anew_owes_nothing_for_the_one_before() {
        let key = caller();
        let open = Errand::Open(
            SHOP,
            Tenancy::new([Principal::of(&key.verifying_key())]),
            "shop".into(),
        );
        let errands = [open.clone(), Errand::Erase(SHOP), open].map(|errand| bytes(&errand));
        let directory = directory(&errands);
        let mut nonces = 0..;
        let mut order = |command: &[u8], grounds: &Grounds| {
            let ingress = ingress(SECOND, nonces.next().unwrap(), command.to_vec());
            let signed = SignedIngress::sign(&key, &kept(&side(b"m", 1)), ingress);
            grounds.order(signed).unwrap().encode()
        };
        let none = Grounds::default();
        let write = |value: &str| {
            let batch = WriteBatch::new().put(SHOP.key(b"a"), value);
            let command = Command::Kv(batch).encode().unwrap();
            command.payload().to_vec()
        };
        // All in one height.
        let block = vec![
            order(b"", &proof(&directory, 0, 2)),
            order(&write("12345"), &none),
            order(&write("1234567"), &none),
            order(b"", &proof(&directory, 1, 2)),
            order(b"", &proof(&directory, 2, 2)),
            order(&write("1"), &none),
        ];
        let mut here = empty();
        let settled = here.apply(&Tick::at(Time::ZERO, block), &vouchers());
        let ran = settled
            .iter()
            .filter(|one| matches!(one, Settled::Applied(_)));
        assert_eq!(ran.count(), 6, "{settled:?}");
        let usage = Residence::tenancy(here.kv(), SHOP)
            .unwrap()
            .unwrap()
            .usage();
        assert_eq!((usage.total(), usage.stored().bytes()), (1, 10 + 2));
    }

    /// The directory, shard 2, which holds `errands` for shard 1.
    fn directory(errands: &[Vec<u8>]) -> Ledger {
        let batch = (0..)
            .zip(errands)
            .fold(WriteBatch::new(), |batch, (place, errand)| {
                batch.put(Errand::key(ShardId::new(1), place), errand.as_slice())
            });
        let mut state = ShardState::new(side(b"m", 2), KvState::default());
        let _applied = state.apply(Version::new(1), Command::Kv(batch)).unwrap();
        let mut ledger = Ledger::new(state);
        // A ledger proves what it holds once it applied a block.
        let _settled = ledger.apply(&Tick::at(Time::ZERO, vec![]), &vouchers());
        ledger
    }

    /// Shard 1, which holds no space yet and believes shard 2.
    fn empty() -> Ledger {
        let state = ShardState::new(side(b"m", 1), KvState::default());
        Ledger::new(state).on(proving()).ruled(Arc::new(RULES))
    }

    /// What `errand` encodes as.
    fn bytes(errand: &Errand) -> Vec<u8> {
        let mut out = Vec::new();
        errand.encode(&mut out).unwrap();
        out
    }

    /// The proof of the errand of shard 1 at `place` in `directory`, as the
    /// committee of shard `by` certifies it.
    fn proof(directory: &Ledger, place: u64, by: u64) -> Grounds {
        let key = Errand::key(ShardId::new(1), place);
        let end = End::Before([key.as_slice(), &[0]].concat());
        let proof = directory.prove_keys(&Span::new(key, end).unwrap()).unwrap();
        Grounds::new(vec![vouched(directory, by, proof)]).unwrap()
    }

    #[test]
    fn a_shard_runs_the_errands_the_directory_is_proved_to_ask() {
        let key = caller();
        let open = Errand::Open(
            SHOP,
            Tenancy::new([Principal::of(&key.verifying_key())]),
            "shop".into(),
        );
        let directory = directory(&[open, Errand::Erase(SHOP)].map(|errand| bytes(&errand)));
        let mut here = empty();
        let mut nonces = 0..;
        let mut bring = |command: &[u8], grounds: &Grounds| {
            let ingress = ingress(100, nonces.next().unwrap(), command.to_vec());
            let signed = SignedIngress::sign(&key, &kept(&side(b"m", 1)), ingress);
            let settled = apply(&mut here, grounds.order(signed).unwrap().encode());
            let ran = Errand::ran(here.kv()).unwrap();
            let there = Residence::tenancy(here.kv(), SHOP).unwrap().is_some();
            match settled {
                Settled::Applied(_) => (String::new(), ran, there),
                Settled::Disallowed(why) => (why.to_string(), ran, there),
                other @ (Settled::Garbled | _) => panic!("{other:?}"),
            }
        };
        let unproved = |place, there| (format!("no proof shows errand {place}"), place, there);
        let (first, second) = (proof(&directory, 0, 2), proof(&directory, 1, 2));

        assert_eq!(bring(b"", &second), unproved(0, false), "not its turn");
        let forged = proof(&directory, 0, 1);
        assert_eq!(bring(b"", &forged), unproved(0, false), "another's word");
        let (why, ran, _) = bring(b"?", &first);
        assert!(why.contains("no command of its own"), "{why}");
        assert_eq!(ran, 0, "nothing ran");

        assert_eq!(bring(b"", &first), (String::new(), 1, true), "opened");
        assert_eq!(bring(b"", &first), unproved(1, true), "once");
        assert_eq!(bring(b"", &second), (String::new(), 2, false), "erased");
        assert_eq!(bring(b"", &second), unproved(2, false), "no more");
    }

    #[test]
    fn a_garbled_errand_does_not_run() {
        let mut long = bytes(&Errand::Erase(SHOP));
        long.push(0);
        for garbled in [b"?".to_vec(), long] {
            let ingress = ingress(100, 0, vec![]);
            let signed = SignedIngress::sign(&caller(), &kept(&side(b"m", 1)), ingress);
            let shown = proof(&directory(&[garbled]), 0, 2);
            let order = shown.order(signed).unwrap().encode();
            let Settled::Disallowed(why) = apply(&mut empty(), order) else {
                panic!("it ran");
            };
            assert_eq!(why.to_string(), "errand 0 is garbled");
        }
    }

    proptest! {
        #[test]
        fn a_tenancy_round_trips(names in prop::collection::vec("[a-z]{0,29}", 0..5)) {
            let tenancy = Tenancy::new(names.iter().map(|name| principal(name)));
            let bytes = encoded(&tenancy);
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Tenancy::decode(&mut reader).unwrap(), tenancy);
            prop_assert!(reader.finish().is_ok());
        }
    }
}
