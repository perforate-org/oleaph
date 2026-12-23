//! The calls of apps a shard takes, and the fuel they may burn.
//!
//! Every member runs every call as it applies the height that holds it,
//! and all come to the same: a call changes the state as any command does,
//! and its reply is in its receipt, for the members to tell alike.

use oleaph_crypto::Principal;
use oleaph_storage::{Call, Caller, Command, Install};

use super::Disallowed;

/// The fuel the calls of one height may burn: once they burned it, the
/// calls after them run at another height. Every member runs every call as
/// it applies the height, so this bounds how long a height takes them:
/// with the last call's own fuel, which is this at most too, about a
/// second.
const HEIGHT_FUEL: u64 = 1_000_000_000;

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

    /// Whether what apps asked for burned its share of the height, half:
    /// the rest is for the calls clients make.
    pub(super) const fn is_half(self) -> bool {
        self.0 >= HEIGHT_FUEL >> 1
    }

    /// Whether `command` has to wait for another height: it is a call, and
    /// those before it burned all this one may.
    pub(super) const fn holds_back(self, command: &Command) -> bool {
        matches!(command, Command::Call(_)) && self.0 >= HEIGHT_FUEL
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
    Ok(Command::Install(install))
}

/// `call`, if `sender` may ask it of the shard.
///
/// It runs an app that is installed, whose body every member holds, never
/// a body it brings. It is made by its sender, or by no one: the app is
/// told of no other caller, whom the sender would only name. A message is
/// not one writer's to deliver.
pub(super) fn call(call: Call, sender: Principal) -> Result<Command, Disallowed> {
    let refused = if call.app_name().is_none() || call.body().is_some() {
        "a call runs an app the shard has installed"
    } else if call.delivery().is_some() {
        "a writer may not deliver a message"
    } else if ![Caller::Anonymous, Caller::Principal(sender)].contains(&call.caller()) {
        "a call is made by its sender or by no one"
    } else {
        return Ok(Command::Call(call));
    };
    Err(Disallowed::new(refused))
}

#[cfg(test)]
mod tests;
