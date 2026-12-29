//! The apps of an area of a shard, such as one of the spaces that share it.
//!
//! The record of them lies in a key of the area
//! ([`group::INSTALLED`]), and so does all that they keep: whatever moves,
//! counts, restores or removes the keys of an area does the same to its apps,
//! and a shard holds nothing more for an area than its keys. An app so knows
//! its name within the area, whatever apps others have.
//!
//! A call of one runs as a call of an app of the shard does, with this record
//! in place of the shard's. It may not ask for what a shard keeps until it is
//! answered: outcalls, timers, messages.

use std::io;

use oleaph_codec::Reader;

use super::Procedures;
use crate::command::body::Digest;
use crate::command::call::Call;
use crate::command::install::{Allowance, AppName, Editions};
use crate::command::script::prefix::Prefix;
use crate::command::txn::WriteBatch;
use crate::group;

/// The apps installed in an area of a shard, and what they may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed(Procedures);

impl Installed {
    /// The key of the record of the apps of `area`.
    #[must_use]
    pub fn key(area: &Prefix) -> Vec<u8> {
        area.key(group::INSTALLED)
    }

    /// What `record`, the value of [`Installed::key`], says of `area`: there
    /// are none without one, or where it is garbled, as no shard writes it.
    #[must_use]
    pub fn read(area: &Prefix, record: Option<&[u8]>) -> Self {
        let read = record.and_then(|record| Procedures::decode(&mut Reader::new(record)).ok());
        Self(Procedures {
            area: Some(area.clone()),
            ..read.unwrap_or_default()
        })
    }

    /// Each app, with the versions of it kept, in name order.
    pub fn apps(&self) -> impl Iterator<Item = (&AppName, &Editions)> {
        self.0.apps()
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

    /// Whether `writes`, which no call of them made, writes where only they or
    /// the shard may.
    #[must_use]
    pub fn guards(&self, writes: &WriteBatch) -> bool {
        self.0.guards(writes)
    }

    /// The same of one `key`.
    #[must_use]
    pub fn keeps(&self, key: &[u8]) -> bool {
        self.0.keeps(key)
    }

    pub(crate) fn into_procedures(self) -> Procedures {
        self.0
    }
}

impl Procedures {
    /// Whether these are the apps that `call` calls one of, if it calls one.
    pub(super) fn are_where(&self, call: &Call) -> bool {
        call.app_name().is_none() || call.place() == self.area.as_ref()
    }

    /// Whether they are those of an area, not the shard's own.
    pub(crate) const fn are_of_area(&self) -> bool {
        self.area.is_some()
    }

    /// The key the shard holds `key` under, one these apps know.
    pub(crate) fn place(&self, key: Vec<u8>) -> Vec<u8> {
        match &self.area {
            Some(area) => area.key(&key),
            None => key,
        }
    }

    /// Whether only the app that `key` is of writes it, or the shard: it lies
    /// in the area of one installed, or says what is, or that one is set up.
    pub(super) fn keeps(&self, key: &[u8]) -> bool {
        let known = match &self.area {
            Some(area) => area.strip(key),
            None => Some(key),
        };
        known.is_some_and(|key| {
            let is_shards = self.area.is_some() && key == group::INSTALLED;
            let owner = || AppName::owning(key);
            is_shards
                || group::is_set_up(key)
                || owner().is_some_and(|app| self.apps.contains_key(app))
        })
    }

    /// The record of them, for the key [`Installed::key`] names.
    ///
    /// # Errors
    ///
    /// When there is too much to count.
    pub(crate) fn record(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.encode(&mut out)?;
        Ok(out)
    }
}
