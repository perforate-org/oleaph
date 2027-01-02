//! Who a client is, and what that lets it do.
//!
//! Where a server asks, a client may do nothing until it showed a password
//! or a pass. What it may do in a space is looked up whenever it does it, so
//! a password that is taken off the list is good for nothing at once.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use oleaph_crypto::{Principal, Trust};
use oleaph_doors::Network;
use oleaph_doors::senders::{Act, Senders};
use oleaph_passes::{Digest, Invalid, Pass, Passwords};
use oleaph_storage::{Access, Deadline};
use parking_lot::RwLock;

use super::After;
use crate::command::Credentials;
use crate::refusal::Refusal;

/// The user that a client is which names none, as in Redis: of a password it
/// says nothing of whose it is.
const DEFAULT: &[u8] = b"default";

/// How many times a client may show what is not good before its connection
/// closes.
const MOST_FAILURES: u8 = 3;

/// Whom a server lets in.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Guests {
    /// Whoever connects, to read and change everything: for a network that
    /// only those reach who may.
    Anyone,
    /// Those who show who they are.
    Known(Known),
}

/// Whom a server knows, and what it lets them do.
#[derive(Debug, Clone)]
pub struct Known {
    /// The name of the space that each database is, by its number.
    spaces: Arc<BTreeMap<u32, String>>,
    writers: BTreeSet<Principal>,
    passwords: Arc<RwLock<Passwords>>,
}

impl Known {
    /// Nobody yet, where the database of each number is the space of that
    /// name.
    #[must_use]
    pub fn of(spaces: impl IntoIterator<Item = (u32, String)>) -> Self {
        Self {
            spaces: Arc::new(spaces.into_iter().collect()),
            writers: BTreeSet::new(),
            passwords: Arc::default(),
        }
    }

    /// The same, and `writers`, each of whom reads and changes the spaces that
    /// they show a pass to.
    #[must_use]
    pub fn and(self, writers: BTreeSet<Principal>) -> Self {
        Self { writers, ..self }
    }

    /// Takes `passwords` from now on and no others, here and wherever this was
    /// cloned to.
    pub fn renew(&self, passwords: Passwords) {
        *self.passwords.write() = passwords;
    }

    /// Who shows `credentials` at `now`.
    fn meet(&self, credentials: &Credentials, now: Deadline) -> Result<Shown, Refusal> {
        let Credentials { user, password } = credentials;
        let user = user.as_deref().filter(|user| *user != DEFAULT);
        let digest = password.digest();
        if self.passwords.read().has(&digest) {
            let is_theirs = user.is_none_or(|user| self.is_called(&digest, user));
            let shown = is_theirs.then_some(Shown::Password(digest));
            return shown.ok_or(Refusal::WrongPassword);
        }
        if self.writers.is_empty() {
            return Err(Refusal::WrongPassword);
        }
        let pass = password.text().ok_or(Refusal::WrongPassword)?;
        let spaces = self.spaces.values().map(String::as_str);
        let holder = Pass::read(pass).and_then(|pass| {
            let trust = Trust::keys_only();
            pass.holder(spaces, (now, &trust))
        });
        let (who, space) = holder.map_err(|invalid| {
            if matches!(invalid, Invalid::Malformed) {
                Refusal::WrongPassword
            } else {
                Refusal::WrongPass(invalid)
            }
        })?;
        let is_theirs = user.is_none_or(|user| user == who.to_string().as_bytes());
        if is_theirs && self.writers.contains(&who) {
            Ok(Shown::Pass(space.to_owned()))
        } else {
            Err(Refusal::WrongPassword)
        }
    }

    /// Whether the password of `digest` is listed as that of `user`.
    fn is_called(&self, digest: &Digest, user: &[u8]) -> bool {
        str::from_utf8(user).is_ok_and(|user| self.passwords.read().is_of(digest, user))
    }

    /// What whoever showed `shown` may do in database `number`, if anything.
    fn access(&self, shown: &Shown, number: u32) -> Option<Access> {
        let space = self.spaces.get(&number)?;
        match shown {
            Shown::Password(digest) => self.passwords.read().access(digest, space),
            Shown::Pass(opened) => (opened == space).then_some(Access::Write),
        }
    }
}

/// What a client showed that was good.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shown {
    /// The password of this digest.
    Password(Digest),
    /// A pass to this space, of one who may write.
    Pass(String),
}

/// Whether a client that shows who it is was someone else before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Before {
    /// It was nobody, or the same.
    Same,
    /// It was.
    Other,
}

/// What a connection may do.
#[derive(Debug)]
pub(crate) enum Standing<'server> {
    /// Everything, and nobody asks who it is.
    Trusted,
    /// What its client showed lets it.
    Asked(Visitor<'server>),
}

/// A client that is asked who it is.
#[derive(Debug)]
pub(crate) struct Visitor<'server> {
    known: &'server Known,
    /// Where it comes from.
    network: Option<Network>,
    shown: Option<Shown>,
    /// How many times in a row it showed what is not good.
    failures: u8,
}

impl<'server> Standing<'server> {
    /// That of a client who comes from `network` to a server of such `guests`.
    pub(crate) const fn of(guests: &'server Guests, network: Option<Network>) -> Self {
        match guests {
            Guests::Anyone => Self::Trusted,
            Guests::Known(known) => Self::Asked(Visitor {
                known,
                network,
                shown: None,
                failures: 0,
            }),
        }
    }

    /// Whether its client is still to show who it is.
    pub(crate) const fn is_awaited(&self) -> bool {
        matches!(self, Self::Asked(Visitor { shown: None, .. }))
    }

    /// Whether what its client showed is good no more.
    pub(super) fn is_over(&self) -> bool {
        match self {
            Self::Asked(Visitor {
                known,
                shown: Some(Shown::Password(digest)),
                ..
            }) => !known.passwords.read().has(digest),
            Self::Asked(_) | Self::Trusted => false,
        }
    }

    /// Takes `credentials`, shown at `now`, in place of what was shown before.
    /// What was shown stays when they are not good.
    pub(super) fn show(
        &mut self,
        credentials: &Credentials,
        now: Deadline,
    ) -> Result<Before, Refusal> {
        let Self::Asked(visitor) = self else {
            return Err(Refusal::Password);
        };
        match visitor.known.meet(credentials, now) {
            Ok(shown) => {
                visitor.failures = 0;
                let before = visitor.shown.as_ref().is_none_or(|before| *before == shown);
                visitor.shown = Some(shown);
                Ok(if before { Before::Same } else { Before::Other })
            }
            Err(refusal) => {
                visitor.failures = visitor.failures.saturating_add(1);
                Senders::here().count(visitor.network, Act::Failure);
                Err(refusal)
            }
        }
    }

    /// Forgets what its client showed.
    pub(super) fn forget(&mut self) {
        if let Self::Asked(visitor) = self {
            visitor.shown = None;
        }
    }

    /// Whether the connection goes on, after so many failures to show who its
    /// client is.
    pub(super) const fn goes_on(&self) -> After {
        match self {
            Self::Asked(visitor) if visitor.failures >= MOST_FAILURES => After::Close,
            Self::Asked(_) | Self::Trusted => After::Open,
        }
    }

    /// What it may do in database `number`, if anything.
    pub(super) fn access(&self, number: u32) -> Option<Access> {
        match self {
            Self::Trusted => Some(Access::Write),
            Self::Asked(visitor) => visitor.known.access(visitor.shown.as_ref()?, number),
        }
    }
}

/// Refuses what needs `needed` of whom `access` lets do less.
pub(super) const fn allowed(access: Option<Access>, needed: Access) -> Result<(), Refusal> {
    match (access, needed) {
        (None, _) => Err(Refusal::Closed),
        (Some(Access::Write), _) | (Some(_), Access::Read) => Ok(()),
        (Some(_), _) => Err(Refusal::OnlyReads),
    }
}
