//! What a shard makes of the commands its senders sign: the key-value
//! model's own commands, or what a shard's own [`Rules`] read them as.
//!
//! Most shards hold data that clients write as they please, within the
//! writers a charter names: a command is a [`Command`] as it encodes. A
//! shard that keeps a record others rely on, such as the registry of the
//! global meta shard, takes only the changes its rules allow instead:
//! every replica reads each command alike, against the state as it
//! stands, into the key-value changes it makes, or refuses it.

use std::fmt;
use std::sync::Arc;

use oleaph_crypto::Principal;
use oleaph_storage::{Caller, Command, Encoded, KvState};

/// How a shard reads the commands its senders sign into changes to its
/// key-value state.
///
/// Every replica of the shard must hold the same rules,
/// and they must read alike on every replica: from the state and the
/// command alone, with no clock, no randomness and no I/O.
pub trait Rules: fmt::Debug + Send + Sync {
    /// What `command`, which `sender` signed, does to `kv`.
    ///
    /// # Errors
    ///
    /// When the rules do not allow it, for the reason given.
    fn read(&self, kv: &KvState, sender: Principal, command: &[u8]) -> Result<Command, Disallowed>;
}

/// Why a shard's rules do not allow a command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Disallowed(Arc<str>);

impl Disallowed {
    /// Disallowed for `reason`.
    #[must_use]
    pub fn new(reason: impl fmt::Display) -> Self {
        Self(reason.to_string().into())
    }
}

/// What a shard reads its commands as.
#[derive(Debug, Clone, Default)]
pub(crate) enum Commands {
    /// The key-value model's own commands, as they encode.
    #[default]
    KeyValue,
    /// What these rules read them as.
    Ruled(Arc<dyn Rules>),
}

/// Why a command does not apply.
pub(crate) enum Unread {
    /// It is not a command.
    Garbled,
    /// The rules do not allow it.
    Disallowed(Disallowed),
}

impl Commands {
    /// What `command`, which `sender` signed, does to `kv`.
    pub(crate) fn read(
        &self,
        kv: &KvState,
        sender: Principal,
        command: Vec<u8>,
    ) -> Result<Command, Unread> {
        match self {
            Self::KeyValue => Encoded::decode(command)
                .map(|encoded| signed_by(encoded.into_command(), sender))
                .map_err(|_| Unread::Garbled),
            Self::Ruled(rules) => rules.read(kv, sender, &command).map_err(Unread::Disallowed),
        }
    }
}

/// `command` as `sender` signed it: a call of an app is made by the
/// sender, whoever the command names, as no replica may speak for one.
fn signed_by(command: Command, sender: Principal) -> Command {
    let Command::Call(call) = command else {
        return command;
    };
    Command::Call(call.by(Caller::Principal(sender)))
}

/// Alike when both read commands as their own, or by the same rules.
impl PartialEq for Commands {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::KeyValue, Self::KeyValue) => true,
            (Self::Ruled(one), Self::Ruled(another)) => {
                std::ptr::addr_eq(Arc::as_ptr(one), Arc::as_ptr(another))
            }
            (Self::KeyValue, Self::Ruled(_)) | (Self::Ruled(_), Self::KeyValue) => false,
        }
    }
}

impl Eq for Commands {}

#[cfg(test)]
mod tests {
    use oleaph_crypto::Principal;
    use oleaph_storage::{AppName, Call, Caller, Command, KvState};

    use super::{Commands, Unread};

    #[test]
    fn an_app_is_called_by_the_sender_whoever_the_command_names() {
        let shop: AppName = "shop".parse().unwrap();
        let sender = Principal::from_bytes(b"sender").unwrap();
        let named = Principal::from_bytes(b"someone else").unwrap();
        let call = Call::app(shop, b"p".to_vec(), Vec::new(), Vec::new());
        let read = |command: Command| {
            let bytes = command.encode().unwrap().payload().to_vec();
            match Commands::KeyValue.read(&KvState::default(), sender, bytes) {
                Ok(read) => read,
                Err(Unread::Garbled | Unread::Disallowed(_)) => panic!("unread"),
            }
        };
        for caller in [Caller::Anonymous, Caller::Principal(named), Caller::Shard] {
            assert_eq!(
                read(Command::Call(call.clone().by(caller))),
                Command::Call(call.clone().by(Caller::Principal(sender))),
                "named {caller:?}"
            );
        }
        let script = Call::new(oleaph_storage::Digest::of(b"x"), Vec::new(), Vec::new());
        assert_eq!(
            read(Command::Call(script.clone())),
            Command::Call(script),
            "a call by digest is made by no one"
        );
    }
}
