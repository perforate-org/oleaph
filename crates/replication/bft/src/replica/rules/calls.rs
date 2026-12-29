//! The calls of apps a shard takes, and the fuel they may burn.
//!
//! Every member runs every call as it applies the height that holds it,
//! and all come to the same: a call changes the state as any command does,
//! and its reply is in its receipt, for the members to tell alike.

use oleaph_crypto::Principal;
use oleaph_storage::{Ahead, Call, Caller, Command, FieldedState, Install, Mailed};

use super::Disallowed;

/// The fuel the calls of one height may burn: once they burned it, the
/// calls after them run at another height. Every member runs every call as
/// it applies the height, so this bounds how long a height takes them:
/// with the last call's own fuel, which is this at most too, about a
/// second.
pub(crate) const HEIGHT_FUEL: u64 = 1_000_000_000;

/// The largest body of a request a controller may let the shard's apps
/// take, 3 MiB: the request travels in one order, which holds 4 MiB with
/// all that is signed with it.
const MOST_REQUEST: usize = 3 << 20;

/// The fuel each whole KiB that a call replies counts for at its height. Every
/// member keeps the reply in its receipt for minutes, so a height that
/// burned little may not hold any number of large ones: it takes some ten
/// MiB of them.
const REPLY_FUEL: u64 = 100_000;

/// The fuel the calls of a height burned so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Burned(u64);

impl Burned {
    /// None.
    pub(super) const fn new() -> Self {
        Self(0)
    }

    /// Counts `fuel` more.
    pub(super) const fn burn(&mut self, fuel: u64) {
        self.0 = self.0.saturating_add(fuel);
    }

    /// Counts a reply of `bytes` bytes.
    pub(super) fn reply(&mut self, bytes: usize) {
        let whole = u64::try_from(bytes >> 10).unwrap_or(u64::MAX);
        self.burn(whole.saturating_mul(REPLY_FUEL));
    }

    /// How much it is.
    pub(super) const fn get(self) -> u64 {
        self.0
    }

    /// Whether what apps asked for burned its share of the height, half:
    /// the rest is for the calls clients make.
    pub(super) const fn is_half(self) -> bool {
        self.0 >= HEIGHT_FUEL >> 1
    }

    /// Whether `command` has to wait for another height: it runs an app, as
    /// one that installs an app with a setup does, and those before it burned
    /// all this one may.
    pub(super) const fn holds_back(self, command: &Command) -> bool {
        let runs = matches!(
            command,
            Command::Call(_)
                | Command::Ahead(_)
                | Command::Mailed(_)
                | Command::Install(Install::App { .. })
        );
        runs && self.0 >= HEIGHT_FUEL
    }
}

/// `install`, if a controller may ask it of the shard: a call it lets burn
/// more than a whole height may would hold every member up.
pub(super) fn install(install: Install) -> Result<Command, Disallowed> {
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
    Ok(Command::Install(install))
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
        .ok_or_else(|| Disallowed::unawaited("no app awaits what came of the mail"))?;
    if kv.addressee(mail) == Some(sender) {
        Ok(Command::Mailed(mailed))
    } else {
        Err(Disallowed::new(NOT_LET_IN))
    }
}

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
/// WebSocket that has an owner, an app's handler is told by the owner alone.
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
/// on, the shard finds itself.
pub(super) fn ahead(
    ahead: Box<Ahead>,
    sender: Principal,
    vouched: impl FnOnce(&Call) -> Result<(), Disallowed>,
) -> Result<Command, Disallowed> {
    if !ahead.call().is_its_to_tell() {
        Err(Disallowed::new(NOT_OWNED))
    } else if claims(ahead.call()) {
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

/// Whether `call` says more of who makes it than that its sender does, or no
/// one: who signed the request it carries, what brought it, or the daemon.
fn claims(call: &Call) -> bool {
    call.proof().is_some() || call.cause().is_some() || call.by_daemon().is_some()
}

/// Whether `call` names `sender` as its caller, or no one.
fn is_made_by(call: &Call, sender: Principal) -> bool {
    [Caller::Anonymous, Caller::Principal(sender)].contains(&call.caller())
}

#[cfg(test)]
mod tests;
