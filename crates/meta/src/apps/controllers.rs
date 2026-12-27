//! Who installs the apps of a crash fault tolerant namespace from outside
//! the cluster.
//!
//! The operator lists the controllers of a namespace, by the keys they
//! join the cluster with as clients. A controller says which apps the
//! namespace runs, what those reach of its keys and who else writes them;
//! what guards the machines that run them, such as the fuel a call may
//! burn or where an app may call out to, stays the operator's. A client
//! that is no controller changes neither, whatever it may read or write.
//!
//! The meta shard records them apart from the namespace:
//!
//! ```text
//! controllers/<id u32 BE>  the keys, as text, one after another
//! ```
//!
//! A Byzantine fault tolerant namespace's controllers are those its
//! charter names.

use std::fmt;
use std::str::FromStr;

use oleaph_codec::DecodeError;
use oleaph_consensus::Transaction;
use oleaph_crypto::VerifyingKey;
use oleaph_shard::NamespaceId;
use oleaph_storage::Install;

use crate::Result;

/// The prefix of every namespace's controllers' key.
const CONTROLLERS: &[u8] = b"controllers/";
/// How no controllers read.
const NONE: &str = "none";

/// The controllers of a namespace, by the keys they join the cluster with.
///
/// Its text form is the keys, one after another, or `none`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Controllers(Vec<VerifyingKey>);

impl Controllers {
    /// No one but the operator.
    pub const NONE: Self = Self(Vec::new());

    /// Whether `key` is one's.
    fn lists(&self, key: &VerifyingKey) -> bool {
        self.0.contains(key)
    }
}

/// The text names no controllers: a word of it is no key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not the keys of controllers")]
#[non_exhaustive]
pub struct BadControllers;

impl FromStr for Controllers {
    type Err = BadControllers;

    fn from_str(text: &str) -> std::result::Result<Self, BadControllers> {
        if text == NONE {
            return Ok(Self::NONE);
        }
        let keys: Vec<VerifyingKey> = text
            .split_whitespace()
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| BadControllers)?;
        if keys.is_empty() {
            return Err(BadControllers);
        }
        Ok(Self(keys))
    }
}

impl fmt::Display for Controllers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some((first, rest)) = self.0.split_first() else {
            return f.write_str(NONE);
        };
        write!(f, "{first}")?;
        rest.iter().try_for_each(|key| write!(f, " {key}"))
    }
}

/// Who has a namespace install something.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Installer<'key> {
    /// The operator, at a node.
    Operator,
    /// Whoever joined the cluster as a client with this key.
    Client(&'key VerifyingKey),
}

/// Whether an installer may have a namespace install something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leave {
    /// It may.
    Given,
    /// It is no controller of the namespace.
    Uncontrolled,
    /// That is the operator's to say.
    Reserved,
}

impl Installer<'_> {
    /// Whether it says which apps `namespace` runs, by the controllers `txn`
    /// reads.
    pub(crate) fn controls(
        self,
        txn: &mut impl Transaction,
        namespace: NamespaceId,
    ) -> Result<bool> {
        match self {
            Self::Operator => Ok(true),
            Self::Client(key) => Ok(read(txn, namespace)?.lists(key)),
        }
    }

    /// Whether it may have `namespace` install `install`, by the
    /// controllers `txn` reads.
    pub(crate) fn leave(
        self,
        txn: &mut impl Transaction,
        namespace: NamespaceId,
        install: &Install,
    ) -> Result<Leave> {
        if matches!(self, Self::Operator) {
            return Ok(Leave::Given);
        }
        if !self.controls(txn, namespace)? {
            return Ok(Leave::Uncontrolled);
        }
        // The rest guards the machines.
        let controls = matches!(
            install,
            Install::App { .. }
                | Install::Trial { .. }
                | Install::Switch { .. }
                | Install::Removal(_)
                | Install::Grants { .. }
                | Install::Writers(_)
        );
        Ok(if controls {
            Leave::Given
        } else {
            Leave::Reserved
        })
    }
}

/// Records `controllers` as those of `namespace` in `txn`.
pub(crate) fn record(
    txn: &mut impl Transaction,
    namespace: NamespaceId,
    controllers: &Controllers,
) {
    let key = controllers_key(namespace);
    if *controllers == Controllers::NONE {
        txn.delete(key);
    } else {
        txn.put(key, controllers.to_string());
    }
}

/// The controllers `txn` reads of `namespace`.
pub(crate) fn read(txn: &mut impl Transaction, namespace: NamespaceId) -> Result<Controllers> {
    let Some(record) = txn.get(&controllers_key(namespace))? else {
        return Ok(Controllers::NONE);
    };
    let controllers = std::str::from_utf8(&record)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or(DecodeError::Invalid)?;
    Ok(controllers)
}

/// The key of the controllers of the namespace `namespace`.
fn controllers_key(namespace: NamespaceId) -> Vec<u8> {
    [CONTROLLERS, &namespace.get().to_be_bytes()].concat()
}

#[cfg(test)]
mod tests;
