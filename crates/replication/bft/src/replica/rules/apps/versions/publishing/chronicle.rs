//! What a shard tells of the versions that its apps were given: when each
//! came, by whom, and where it came from, and who paused them.

use std::collections::{BTreeMap, VecDeque};
use std::io;

use oleaph_changes::{Author, Change, Entry, History};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{AppName, Debut, Digest, Edition, FieldedState, Install};

use super::delivery::text;
use super::{app, read_ordered, seconds};
use crate::replica::rules::apps::versions::{Done, Lineups};
use crate::view::Time;
use crate::wire::put_count;

/// How many changes of an app are told, the newest. They are part of what
/// members hold in memory and hand one another, so they are fewer than a crash
/// fault tolerant space keeps on disk.
const KEPT: usize = 32;

pub(crate) mod housed;

/// What an install does to an app that its history tells of, if it is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Putting {
    app: AppName,
    /// The version it is about, or none for the one that runs.
    digest: Option<Digest>,
    /// None if the app has the version where it is put, or was paused so.
    change: Option<Change>,
    /// How often the live version had changed, as a controller approved it.
    turn: Option<u64>,
    by: Author,
    at: Time,
}

impl Putting {
    /// What `install` does, if it puts a version or pauses an app: `by` has it done at `at`.
    pub(crate) fn of(install: &Install, by: Author, at: Time) -> Option<Self> {
        let put = |debut: Debut| {
            if debut.is_live() {
                Change::Live
            } else {
                Change::Tried
            }
        };
        let whole = install.version();
        let whole = whole.map(|(app, body, debut)| (app, Digest::component(body), put(debut)));
        let (app, digest, change, turn) = match (whole, install) {
            (Some((app, digest, change)), _) => (app, Some(digest), change, None),
            (
                None,
                Install::Assembly {
                    app,
                    debut,
                    manifest,
                },
            ) => (app, Some(manifest.body()), put(*debut), None),
            (None, Install::Switch { app, digest }) => (app, Some(*digest), Change::Switched, None),
            (None, Install::Pause { app, pausing }) => {
                (app, None, Change::Pausing(pausing.clone()), None)
            }
            (None, Install::Approval { app, digest, turn }) => {
                (app, Some(*digest), Change::Switched, Some(*turn))
            }
            (None, Install::Within { install, .. }) => return Self::of(install, by, at),
            (None, Install::Removal(_) | _) => return None,
        };
        Some(Self {
            app: app.clone(),
            digest,
            change: Some(change),
            turn,
            by,
            at,
        })
    }

    /// What it does over what `apps` are, before it is applied.
    pub(crate) fn over(mut self, apps: Lineups<'_>) -> Self {
        if self.done(apps).is_some() {
            self.change = None;
        }
        self
    }

    /// The version that it was done with, if `apps` have it done: the app has the
    /// version where it is put, or pausing it so again would change nothing.
    fn done(&self, apps: Lineups<'_>) -> Option<Digest> {
        let kept = apps.of(&self.app)?;
        let digest = self.digest.unwrap_or_else(|| kept.live());
        let is_done = match &self.change {
            Some(Change::Tried) => kept.tried().contains(&digest),
            Some(Change::Pausing(pausing)) => {
                let pauses = apps.pauses_of(&self.app);
                let mut again = pauses.clone();
                again.change(pausing.clone());
                again == pauses
            }
            _ => kept.live() == digest,
        };
        is_done.then_some(digest)
    }

    /// What is told of it, and of which app, if `apps` have it done and it changed
    /// something.
    pub(crate) fn told(&self, apps: Lineups<'_>) -> Option<Telling> {
        let step = (self.change.clone()?, self.done(apps)?);
        Some(Telling::new(&self.app, step, (self.by.clone(), self.at)))
    }

    /// How often the live version of `app` has changed now that it is `live`,
    /// if a controller approved just that.
    pub(super) fn turn(&self, app: &AppName, live: Digest) -> Option<u64> {
        let turn = self
            .turn
            .filter(|_| self.app == *app && self.digest == Some(live));
        turn.map(|turn| turn.saturating_add(1))
    }
}

/// What is told of an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Telling {
    app: AppName,
    entry: Entry,
}

impl Telling {
    /// That `by` had a version of `app` take the step at `at`.
    pub(crate) fn new(app: &AppName, (change, digest): Done, (by, at): (Author, Time)) -> Self {
        Self {
            app: app.clone(),
            entry: Entry::new(seconds(at), (change, Edition::of(digest)), by),
        }
    }
}

/// The newest changes of the versions of each app, the newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Chronicle(BTreeMap<AppName, VecDeque<Entry>>);

impl Chronicle {
    /// None.
    pub(super) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Takes over what `other` tells of apps that this tells nothing of: each
    /// shard of a space tells the same but for the times.
    pub(super) fn join(&mut self, other: &Self) {
        for (app, entries) in &other.0 {
            let _own = self.0.entry(app.clone()).or_insert_with(|| entries.clone());
        }
    }

    /// Notes `putting`, if `kv` has it done, and forgets the apps that `kv`
    /// does not have.
    pub(super) fn note(&mut self, kv: &FieldedState, putting: Option<&Putting>) {
        if let Some(telling) = putting.and_then(|putting| putting.told(Lineups::OfShard(kv))) {
            self.put(telling);
        }
        self.0
            .retain(|app, _| kv.apps().any(|(name, _)| name == app));
    }

    /// Tells first that `by` had a version of `app` take `step` at `at`.
    pub(super) fn tell(&mut self, (app, step): (&AppName, Done), by: Author, at: Time) {
        self.put(Telling::new(app, step, (by, at)));
    }

    /// Puts what `telling` says first of what it tells of its app.
    fn put(&mut self, Telling { app, entry }: Telling) {
        let entries = self.0.entry(app).or_default();
        entries.push_front(entry);
        entries.truncate(KEPT);
    }

    /// What it tells of `app`.
    pub(super) fn of(&self, app: &AppName) -> History {
        let entries = self.0.get(app);
        History::new(entries.into_iter().flatten().cloned().collect())
    }

    /// Writes a count, and for each app its name and its history as text.
    ///
    /// # Errors
    ///
    /// When there are more than a `u32` counts.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        for app in self.0.keys() {
            put_bytes(out, app.as_str().as_bytes())?;
            put_bytes(out, self.of(app).to_string().as_bytes())?;
        }
        Ok(())
    }

    /// Reads what [`Chronicle::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is not as [`Chronicle::encode`] puts it.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let read = |entry: &mut Reader<'_>| {
            let name = app(entry)?;
            let history: History = text(entry)?.parse().map_err(|_| DecodeError::Invalid)?;
            Ok((name, history.iter().cloned().collect()))
        };
        read_ordered(reader, read).map(Self)
    }
}
