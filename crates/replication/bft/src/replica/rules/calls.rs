//! The calls of apps a shard takes, and the fuel they may burn.
//!
//! Every member runs every call as it applies the height that holds it,
//! and all come to the same: a call changes the state as any command does,
//! and its reply is in its receipt, for the members to tell alike.

use std::collections::BTreeMap;

use oleaph_crypto::Principal;
use oleaph_storage::{
    Ahead, Allowance, Call, Caller, Command, FieldedState, Install, Installed, Mailed, Pauses,
    Pausing, Prefix,
};

use super::Disallowed;

/// The fuel the calls of one height may burn: once they burned it, the
/// calls after them run at another height. Every member runs every call as
/// it applies the height, so this bounds how long a height takes them:
/// with the last call's own fuel, which is this at most too, about a
/// second.
pub(crate) const HEIGHT_FUEL: u64 = 1_000_000_000;

/// The most fuel that burns before the calls of a height that waited since one
/// before it stop running ahead of those it holds: the rest of the
/// [half](Burned::is_half) is for what apps asked for.
pub(crate) const WAITED_FUEL: u64 = HEIGHT_FUEL >> 2;

/// The largest body of a request a controller may let the shard's apps
/// take, 3 MiB: the request travels in one order, which holds 4 MiB with
/// all that is signed with it.
const MOST_REQUEST: usize = 3 << 20;

/// The fuel each whole KiB that a call replies counts for at its height. Every
/// member keeps the reply in its receipt for minutes, so a height that
/// burned little may not hold any number of large ones: it takes some ten
/// MiB of them.
const REPLY_FUEL: u64 = 100_000;

/// The fuel a message that an app of a space that shares the shard publishes
/// counts for: every member tells it to every node. A height takes some three
/// thousand of them, fewer than a node may have waiting for another, where one
/// space's would push out those of others.
const PUBLISHING_FUEL: u64 = 300_000;

/// The fuel each whole KiB of one counts for besides: many times what a reply
/// does, which every member tells only one.
const PUBLISHED_FUEL: u64 = 1_000_000;

/// The fuel an answer that a member got from the web for an app of a space that
/// shares the shard counts for, besides what a reply as long does: the member
/// asked a server, and every member checks its signature.
const ANSWERING_FUEL: u64 = 500_000;

/// The fuel that each KiB of a body put together for a space that shares the
/// shard counts for: every member unpacks it, and compiles it beside the
/// heights.
const BODY_FUEL: u64 = 6_000;

/// The fuel the calls of a height burned so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Burned {
    all: u64,
    /// Of that, the calls of the apps of each space that shares the shard.
    each: BTreeMap<Prefix, u64>,
    /// What each of those is to be told that it used, and was not.
    owed: BTreeMap<Prefix, u64>,
}

impl Burned {
    /// None.
    pub(super) const fn new() -> Self {
        Self {
            all: 0,
            each: BTreeMap::new(),
            owed: BTreeMap::new(),
        }
    }

    /// Counts `fuel` more, of an app of `area` if it is of a space's.
    pub(super) fn burn(&mut self, area: Option<&Prefix>, fuel: u64) {
        self.all = self.all.saturating_add(fuel);
        if let Some(area) = area {
            let own = self.each.entry(area.clone()).or_default();
            *own = own.saturating_add(fuel);
            self.owe(area, fuel);
        }
    }

    /// Counts `fuel` as used by the space of `area`, whatever its height.
    fn owe(&mut self, area: &Prefix, fuel: u64) {
        let owed = self.owed.entry(area.clone()).or_default();
        *owed = owed.saturating_add(fuel);
    }

    /// Takes what the space of `area` was not told yet that it used.
    pub(super) fn take_owed(&mut self, area: &Prefix) -> u64 {
        self.owed.remove(area).unwrap_or_default()
    }

    /// Counts a reply of `bytes` bytes.
    pub(super) fn reply(&mut self, area: Option<&Prefix>, bytes: usize) {
        self.burn(area, for_each_kib(bytes, REPLY_FUEL));
    }

    /// Counts a message of `bytes` bytes that an app of `area` published.
    pub(super) fn publish(&mut self, area: &Prefix, bytes: usize) {
        let fuel = for_each_kib(bytes, PUBLISHED_FUEL).saturating_add(PUBLISHING_FUEL);
        self.burn(Some(area), fuel);
    }

    /// Counts an answer of `bytes` bytes that a member got from the web for an app
    /// of `area`: it goes through the shard's blocks, as a reply does not.
    pub(super) fn answer(&mut self, area: &Prefix, bytes: usize) {
        let fuel = for_each_kib(bytes, REPLY_FUEL).saturating_add(ANSWERING_FUEL);
        self.burn(Some(area), fuel);
    }

    /// Counts a body of `bytes` bytes put together: beside the heights, so
    /// that it takes nothing of what this one may burn.
    pub(super) fn make(&mut self, area: &Prefix, bytes: usize) {
        self.owe(area, for_each_kib(bytes, BODY_FUEL));
    }

    /// How much it is.
    pub(super) const fn get(&self) -> u64 {
        self.all
    }

    /// How much of it is of the apps of `area`.
    pub(super) fn of(&self, area: &Prefix) -> u64 {
        self.each.get(area).copied().unwrap_or_default()
    }

    /// Whether this height is to run no more once `fuel` more is burned.
    pub(super) const fn is_spent_after(&self, fuel: u64) -> bool {
        self.all.saturating_add(fuel) >= HEIGHT_FUEL
    }

    /// Whether what apps asked for burned its share of the height, half:
    /// the rest is for the calls clients make.
    pub(super) const fn is_half(&self) -> bool {
        self.all >= HEIGHT_FUEL >> 1
    }

    /// Whether `command` has to wait for another height: it runs an app, as
    /// one that installs an app with a setup does, and those before it burned all this
    /// one may, or those of the apps of its space did as much as one call.
    pub(super) fn holds_back(&self, command: &Command) -> bool {
        let calls = match command {
            Command::Call(_) | Command::Ahead(_) | Command::Mailed(_) => true,
            Command::Install(Install::Within { install, .. }) => is_app(install),
            Command::Install(install) => is_app(install),
            Command::Kv(_) | _ => false,
        };
        let is_spent = |area| self.of(area) >= Installed::FUEL.get();
        calls && (self.all >= HEIGHT_FUEL || command.place().is_some_and(is_spent))
    }
}

/// Whether `install` installs an app that runs from then on.
const fn is_app(install: &Install) -> bool {
    matches!(install, Install::App { .. })
}

/// What a call counts as that burned `fuel` and replied `bytes` bytes.
pub(crate) fn of_call(fuel: u64, bytes: usize) -> u64 {
    fuel.saturating_add(for_each_kib(bytes, REPLY_FUEL))
}

/// `fuel` for each whole KiB of `bytes`.
fn for_each_kib(bytes: usize, fuel: u64) -> u64 {
    let whole = u64::try_from(bytes >> 10).unwrap_or(u64::MAX);
    whole.saturating_mul(fuel)
}

/// `install`, if a controller may ask it of the shard: a call it lets burn
/// more than a whole height may would hold every member up.
pub(super) fn install(install: Install) -> Result<Command, Disallowed> {
    checked(install).map(Command::Install)
}

/// `install`, if a shard may run its apps so.
fn checked(install: Install) -> Result<Install, Disallowed> {
    if matches!(install, Install::Fuel(fuel) if fuel.get() > HEIGHT_FUEL) {
        return Err(Disallowed::new(format_args!(
            "a call may burn {HEIGHT_FUEL} at most"
        )));
    }
    if matches!(install, Install::Bodies(bodies) if bodies.request() > MOST_REQUEST) {
        return Err(Disallowed::new(format_args!(
            "the body of a request may hold {} MiB at most",
            MOST_REQUEST >> 20
        )));
    }
    if matches!(install, Install::Versions(_) | Install::Setup { .. }) {
        // No record that every member trusts holds the body.
        return Err(Disallowed::new(
            "the versions of an app come with their bodies",
        ));
    }
    if matches!(install, Install::Rewriting(_)) {
        return Err(Disallowed::new(
            "the members have an app rewrite its data without being told",
        ));
    }
    if let Install::Pause {
        pausing: Pausing::Only(pauses),
        ..
    } = &install
        && *pauses != Pauses::NONE
    {
        // The members keep what was asked for in memory, as the app's history.
        return Err(Disallowed::new("an app is paused for one thing at a time"));
    }
    Ok(install)
}

/// `install`, if a writer of a space that shares the shard may ask it of the
/// space's apps.
///
/// Who writes to the space, its shard's record of it says, and what it may
/// use, the shard's quota does. Its apps may reach nothing past their own keys
/// yet; where they call out to is the space's to say, and only the places that
/// all the world reaches.
pub(super) fn install_within(install: Install) -> Result<Install, Disallowed> {
    let install = checked(install)?;
    let most = Allowance::DEFAULT;
    let refused = match &install {
        Install::App { .. }
        | Install::Trial { .. }
        | Install::Leaving { .. }
        | Install::Switch { .. }
        | Install::Format { .. }
        | Install::Steer { .. }
        | Install::Removal(_)
        | Install::Erasure(_)
        | Install::Config { .. }
        | Install::Pause { .. }
        | Install::Bodies(_)
        | Install::Destinations(_)
        | Install::Daemons(_)
        | Install::SignIns(_)
        | Install::Reads { .. }
        | Install::Part(_)
        | Install::Assembly { .. }
        | Install::Preparation(_)
        | Install::Enrolment { .. }
        | Install::Dismissal(_) => return Ok(install),
        Install::Fuel(fuel) if *fuel <= Installed::FUEL => return Ok(install),
        Install::ReadFuel(fuel) if *fuel <= most.read_fuel() => return Ok(install),
        Install::Heap(heap) if *heap <= most.heap() => return Ok(install),
        Install::Fuel(_) | Install::ReadFuel(_) | Install::Heap(_) => {
            "a call may not use as much on a shard that spaces share"
        }
        Install::Grants { .. } | _ => {
            "the apps of a space that shares its shard take no such change"
        }
    };
    Err(Disallowed::new(refused))
}

/// What came of a mail, if the shard that holds `kv` awaits it and `sender`
/// is the daemon it was for: no one else knows what its program answered.
pub(super) fn mailed(
    mailed: Mailed,
    kv: &FieldedState,
    sender: Principal,
) -> Result<Command, Disallowed> {
    let (_, mail) = kv
        .posted(mailed.id())
        .ok_or_else(|| Disallowed::unawaited(UNAWAITED))?;
    if kv.addressee(mail) == Some(sender) {
        Ok(Command::Mailed(mailed))
    } else {
        Err(Disallowed::new(NOT_LET_IN))
    }
}

/// Why what came of a mail is refused that no app awaits.
pub(super) const UNAWAITED: &str = "no app awaits what came of the mail";

/// Why what one says as a daemon is refused.
pub(super) const NOT_LET_IN: &str =
    "the space lets no daemon of that name in that signs as this one";

/// `call`, if `sender` may ask it of the shard.
///
/// It runs an app that is installed, whose body every member holds, never
/// a body it brings. It is made by its sender, or by no one, or by whoever
/// signed the request it carries, as `vouched` checks: the app is told of
/// no other caller, whom the sender would only name. A message is not one
/// writer's to deliver, nor an answer, but for one `vouched` knows the shard
/// owes its handler; a signed request says itself how it is. A daemon that
/// the space lets in is known by whom its call is signed as. Of a
/// WebSocket that has an owner, an app's handler is told by the owner alone. What
/// other servers answered is nobody's to tell.
pub(super) fn call(
    call: Call,
    sender: Principal,
    vouched: impl FnOnce(&Call) -> Result<(), Disallowed>,
) -> Result<Command, Disallowed> {
    may(&call, sender, vouched).map(|()| Command::Call(call))
}

/// Whether [`call`] lets `sender` ask `call` of the shard.
pub(crate) fn may(
    call: &Call,
    sender: Principal,
    vouched: impl FnOnce(&Call) -> Result<(), Disallowed>,
) -> Result<(), Disallowed> {
    let refused = if call.app_name().is_none() || call.body().is_some() {
        "a call runs an app the shard has installed"
    } else if !call.is_its_to_tell() {
        NOT_OWNED
    } else if call.answers().is_some() {
        UNHEARD
    } else if claims(call) {
        return vouched(call);
    } else if !is_made_by(call, sender) {
        ANOTHER_S
    } else {
        return Ok(());
    };
    Err(Disallowed::new(refused))
}

/// The first phase of a call across shards, if `sender` may ask it of the
/// shard: a call it may ask of one shard alone, as [`call`] says. What it
/// writes, and that it takes the message it delivers or the answer it hands
/// on, the shard finds itself. One that says what other servers answered it is
/// for `vouched` too, which knows what the shard itself heard.
pub(super) fn ahead(
    ahead: Box<Ahead>,
    sender: Principal,
    vouched: impl FnOnce(&Call) -> Result<(), Disallowed>,
) -> Result<Command, Disallowed> {
    if !ahead.call().is_its_to_tell() {
        Err(Disallowed::new(NOT_OWNED))
    } else if claims(ahead.call()) || ahead.call().answers().is_some() {
        vouched(ahead.call()).map(|()| Command::Ahead(ahead))
    } else if is_made_by(ahead.call(), sender) {
        Ok(Command::Ahead(ahead))
    } else {
        Err(Disallowed::new(ANOTHER_S))
    }
}

/// Why a call that names another caller than its sender is refused.
const ANOTHER_S: &str = "a call is made by its sender or by no one";

/// Why a call that tells of what another said on their `WebSocket` is
/// refused.
const NOT_OWNED: &str = "only its owner speaks on a WebSocket";

/// Why a call that brings what other servers answered is refused: its sender
/// may have made that up.
pub(super) const UNHEARD: &str = "a call does not say what others answered it";

/// Whether `call` says more of who makes it than that its sender does, or no
/// one: who signed the request it carries, what brought it, or the daemon; or
/// that a shard gave it a random value.
fn claims(call: &Call) -> bool {
    let said = call.proof().is_some() || call.cause().is_some() || call.by_daemon().is_some();
    said || call.is_by_shard()
}

/// Whether `call` names `sender` as its caller, or no one.
fn is_made_by(call: &Call, sender: Principal) -> bool {
    [Caller::Anonymous, Caller::Principal(sender)].contains(&call.caller())
}

#[cfg(test)]
mod tests;
