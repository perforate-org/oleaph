//! Who made a call, as the node that took it in was told.

use crate::__bindings::oleaph::db::caller::{self, Caller as Told};

/// Who made a call: the same on every replica, so a procedure may decide
/// by it what the call may do.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Caller {
    /// No one proved who they are.
    Anonymous,
    /// The principal whose key, or chain of delegations, signed the
    /// request.
    Principal(Principal),
    /// The program of a daemon of the same space, which `oleaph daemon --app`
    /// lets call the app: the daemon's name.
    Daemon(String),
    /// The database itself: the call that takes an outcall's answer, a
    /// message's reply, a timer, or delivers a message.
    Shard,
}

/// Who signed a request: up to 29 bytes, in the form of the Internet
/// Computer's principals, so that an identity made for it names the same
/// caller here.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Principal(Vec<u8>);

impl Principal {
    /// Its bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The principal of `bytes`, for a test.
    #[cfg(test)]
    pub(crate) const fn of(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl Caller {
    /// The caller of the call that runs.
    pub(crate) fn current() -> Self {
        match caller::get() {
            Told::Anonymous => caller::daemon().map_or(Self::Anonymous, Self::Daemon),
            Told::Principal(bytes) => Self::Principal(Principal(bytes)),
            Told::Shard => Self::Shard,
        }
    }

    /// The principal that made the call, if one signed it.
    #[must_use]
    pub const fn principal(&self) -> Option<&Principal> {
        match self {
            Self::Principal(principal) => Some(principal),
            Self::Anonymous | Self::Daemon(_) | Self::Shard => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Caller, Principal};

    #[test]
    fn a_caller_names_its_principal_only_when_one_signed() {
        let signed = Caller::Principal(Principal(b"signer".to_vec()));
        assert_eq!(
            signed.principal().map(Principal::as_bytes),
            Some(b"signer".as_slice())
        );
        assert_eq!(Caller::Anonymous.principal(), None);
        assert_eq!(Caller::Shard.principal(), None);
        assert_eq!(Caller::Daemon("bot".to_owned()).principal(), None);
    }
}
