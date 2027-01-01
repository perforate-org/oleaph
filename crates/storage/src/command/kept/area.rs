//! The apps of an area of a shard, such as one of the spaces that share it.
//!
//! The record of them lies in a key of the area
//! ([`group::INSTALLED`]), what their bodies are made of in another, and so
//! does all that they keep: whatever moves,
//! counts, restores or removes the keys of an area does the same to its apps,
//! and a shard holds nothing more for an area than its keys. An app so knows
//! its name within the area, whatever apps others have.
//!
//! A call of one runs as a call of an app of the shard does, with this record
//! in place of the shard's, and one that takes a message, answers a daemon,
//! sets a timer, or sends a message to another of them, a request to the web or
//! a mail to a daemon says so in a key ([`Receipts`](receipts::Receipts),
//! [`Turns`](turns::Turns), [`Asks`](asks::Asks)).

pub(crate) mod asks;
pub(crate) mod mails;
pub(crate) mod receipts;
pub(crate) mod requests;
pub(crate) mod timers;
pub(crate) mod turns;

use oleaph_codec::Reader;

use super::Procedures;
use super::rewriting::Rewriting;
use crate::command::app::AppName;
use crate::command::body::Digest;
use crate::command::install::{
    Allowance, Daemons, Destinations, Editions, Fuel, Install, Pauses, Reads, SignIns,
};
use crate::command::script::{Members, Script};
use crate::command::txn::{KvOp, WriteBatch};
use crate::command::{Command, OfKeys};
use crate::group;
use crate::span::Prefix;

/// The apps installed in an area of a shard, and what they may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed(Procedures);

impl Installed {
    /// The most a call of one may burn, and what it may until the area says
    /// less: a fifth of what the calls of an area's shard may together before
    /// its other commands go on, as others have apps there too.
    pub const FUEL: Fuel = Fuel::new(200_000_000);

    /// The key of the record of the apps of `area`.
    #[must_use]
    pub fn key(area: &Prefix) -> Vec<u8> {
        area.key(group::INSTALLED)
    }

    /// The key of what the bodies of the apps of `area` are made of, which its
    /// shard writes if it holds them itself.
    #[must_use]
    pub fn made_of(area: &Prefix) -> Vec<u8> {
        area.key(group::MADE_OF)
    }

    /// The key of who may put versions of the apps of `area` without the key of
    /// one who writes to it, which its shard writes.
    #[must_use]
    pub fn publishers(area: &Prefix) -> Vec<u8> {
        area.key(group::PUBLISHERS)
    }

    /// The key of how far the new versions of the apps of `area` are that some
    /// people get first, which its shard writes.
    #[must_use]
    pub fn rollouts(area: &Prefix) -> Vec<u8> {
        area.key(group::ROLLOUTS)
    }

    /// What the keys begin with that tell which versions the apps of `area` were
    /// given, which its shard writes, before the name of the app.
    #[must_use]
    pub fn history(area: &Prefix) -> Vec<u8> {
        area.key(group::HISTORY)
    }

    /// Whether `own`, a key of an area as it knows it, is one of those that say
    /// who publishes and how far new versions are: the
    /// members of its shard have to do with what they say.
    #[must_use]
    pub fn is_for_members(own: &[u8]) -> bool {
        [group::PUBLISHERS, group::ROLLOUTS].contains(&own)
    }

    /// What `record`, the value of [`Installed::key`], says of `area`: there
    /// are none without one, or where it is garbled, as no shard writes it.
    #[must_use]
    pub fn read(area: &Prefix, record: Option<&[u8]>) -> Self {
        let read = record.and_then(|record| Procedures::decode(&mut Reader::new(record)).ok());
        let mut apps = read.unwrap_or_default();
        let fuel = apps.allowance().fuel().min(Self::FUEL);
        apps.install(Install::Fuel(fuel));
        apps.area = Some(area.clone());
        Self(apps)
    }

    /// The same, where what they answer is noted among what the apps of `shard`
    /// do, which they are on.
    pub(crate) fn noting_as(self, shard: &Procedures) -> Self {
        Self(self.0.noting_as(shard))
    }

    /// Each app, with the versions of it kept, in name order.
    pub fn apps(&self) -> impl Iterator<Item = (&AppName, &Editions)> {
        self.0.apps()
    }

    /// The values that `app` has in a format of before, as far as is known.
    #[must_use]
    pub fn rewriting(&self, app: &AppName) -> Option<&Rewriting> {
        self.0.rewriting(app)
    }

    /// The digest of the body of each version kept.
    pub fn versions(&self) -> impl Iterator<Item = Digest> {
        self.apps().flat_map(|(_, kept)| kept.all())
    }

    /// What a call of one may use.
    #[must_use]
    pub const fn allowance(&self) -> Allowance {
        self.0.allowance()
    }

    /// Where they may call out to.
    #[must_use]
    pub const fn destinations(&self) -> &Destinations {
        self.0.destinations()
    }

    /// The daemons of other spaces that may call them.
    #[must_use]
    pub const fn outsiders(&self) -> &Daemons {
        self.0.outsiders()
    }

    /// The apps whose sign-ins they take.
    #[must_use]
    pub const fn sign_ins(&self) -> &SignIns {
        self.0.sign_ins()
    }

    /// How the calls of `app` that only read are answered.
    #[must_use]
    pub fn reads(&self, app: &AppName) -> Reads {
        self.0.reads(app)
    }

    /// Whether only a call of the app that `key` is of writes it, or the shard.
    #[must_use]
    pub fn keeps(&self, key: &[u8]) -> bool {
        self.0.keeps(key)
    }

    /// What nobody may ask `app` for a while.
    #[must_use]
    pub fn pauses_of(&self, app: &AppName) -> Pauses {
        self.0.pauses_of(app)
    }

    pub(crate) const fn procedures(&self) -> &Procedures {
        &self.0
    }

    pub(crate) fn into_procedures(self) -> Procedures {
        self.0
    }
}

/// The keys that `command` may change in `area` which an app may be the only one
/// to write, whatever apps there are: none if it is not of
/// [keys alone](Command::is_of_keys).
pub(crate) fn guarded<'c>(
    area: &'c Prefix,
    command: &'c Command,
) -> impl Iterator<Item = &'c [u8]> {
    let (batch, script) = match command.of_keys() {
        Some(OfKeys::Writes(batch)) => (Some(batch), None),
        Some(OfKeys::Txn(transaction)) => (Some(transaction.writes()), None),
        Some(OfKeys::Script(script)) => (None, Some(script)),
        None => (None, None),
    };
    let written = batch.into_iter().flat_map(WriteBatch::ops).map(KvOp::key);
    // Members lie with their heads: no app's area lies among any.
    let changed = script.into_iter().flat_map(Script::ops);
    let changed = changed.filter(|op| !op.only_reads()).flat_map(|op| {
        let heads = op.clears().map(Members::head);
        std::iter::once(op.key()).chain(heads)
    });
    let near = |key: &&[u8]| area.strip(key).is_some_and(group::is_near_apps);
    written.chain(changed).filter(near)
}
