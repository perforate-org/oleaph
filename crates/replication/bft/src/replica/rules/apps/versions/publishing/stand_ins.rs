//! The apps of a shard that stand in for another one for its pull requests:
//! each has the version of one, and data of its own.
//!
//! One is removed with its data once a job closes it, a controller uninstalls
//! it, or no version came for [`AppName::STANDS`]. The shard erases a batch of
//! keys at a time, and keeps the name for the stand-in until all are gone. So
//! what an app in its own right keeps is never taken for a stand-in's. When the
//! keys of two shards come together and the app was one in its own right on
//! either, it is that from then on. `specs/publish/ledgers.qnt` models this.

use std::collections::BTreeMap;
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{AppName, Deadline};

use super::{app, read_ordered};
use crate::replica::Disallowed;
use crate::replica::imports::moment;
use crate::view::Time;
use crate::wire::put_count;

/// Until when each app lasts that stands in for another one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct StandIns(BTreeMap<AppName, Time>);

impl StandIns {
    /// None.
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Whether `name` is that of one.
    pub(super) fn has(&self, name: &AppName) -> bool {
        self.0.contains_key(name)
    }

    /// Whether a version of `name`, which is to stand in for `app`, may come at
    /// `now` where `is_there` tells which apps the shard has.
    ///
    /// # Errors
    ///
    /// Why not.
    pub(super) fn room(
        &self,
        (app, name): (&AppName, &AppName),
        is_there: impl Fn(&AppName) -> bool,
        now: Time,
    ) -> Result<(), Disallowed> {
        match self.0.get(name) {
            Some(until) if *until <= now || !is_there(name) => {
                return Err(Disallowed::new(format_args!(
                    "{name} is being removed: bring this again once it is"
                )));
            }
            Some(_) => return Ok(()),
            None if is_there(name) => {
                return Err(Disallowed::new(format_args!(
                    "{name} is the name of another app"
                )));
            }
            None => {}
        }
        let others = self.0.iter();
        let others = others.filter(|(other, until)| **until > now && other.stands_for(app));
        if others.count() >= AppName::STAND_INS {
            return Err(Disallowed::new(format_args!(
                "{app} has {} apps for pull requests, as many as it may: close some",
                AppName::STAND_INS
            )));
        }
        Ok(())
    }

    /// Has `name`, a version of which comes at `now`, last as long from then.
    pub(super) fn put(&mut self, name: AppName, now: Time) {
        let _before = self.0.insert(name, now.after(AppName::STANDS));
    }

    /// Has `name`, if it is one, last until `now` at most.
    pub(super) fn close(&mut self, name: &AppName, now: Time) {
        if let Some(until) = self.0.get_mut(name) {
            *until = now.min(*until);
        }
    }

    /// Those that are to go at `now`, where `is_there` tells which apps the
    /// shard has.
    pub(super) fn leaving(
        &self,
        is_there: impl Fn(&AppName) -> bool,
        now: Deadline,
    ) -> Vec<AppName> {
        let all = self.0.iter();
        let gone = all.filter(|(name, until)| moment(**until) <= now || !is_there(name));
        gone.map(|(name, _)| name.clone()).collect()
    }

    /// The first moment that one is to go at, if there is any.
    pub(super) fn next(&self, is_there: impl Fn(&AppName) -> bool) -> Option<Deadline> {
        let ends = self.0.iter().map(|(name, until)| {
            if is_there(name) {
                moment(*until)
            } else {
                Deadline::ZERO
            }
        });
        ends.min()
    }

    /// Forgets `name`, of which nothing is left.
    pub(super) fn forget(&mut self, name: &AppName) {
        let _until = self.0.remove(name);
    }

    /// Takes over those of `other`, whose shard's keys came to that of these.
    /// `here` and `there` tell which apps the two have: one that is on either
    /// and stands in for none there is one in its own right.
    pub(super) fn join(
        &mut self,
        other: &Self,
        here: impl Fn(&AppName) -> bool,
        there: impl Fn(&AppName) -> bool,
    ) {
        self.0.retain(|name, _| other.has(name) || !there(name));
        for (name, until) in &other.0 {
            if self.has(name) || !here(name) {
                let last = self.0.entry(name.clone()).or_insert(*until);
                *last = (*last).max(*until);
            }
        }
    }

    /// Writes them as a count and as many entries.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        for (name, until) in &self.0 {
            put_bytes(out, name.as_str().as_bytes())?;
            out.extend_from_slice(&until.get().to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`StandIns::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is not as [`StandIns::encode`] puts it.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let read = |entry: &mut Reader<'_>| Ok((app(entry)?, Time::new(entry.read()?)));
        read_ordered(reader, read).map(Self)
    }
}
