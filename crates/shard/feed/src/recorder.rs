//! What each version changed, which a replica keeps in files beside its state
//! while its space has it do so ([`Recording`]).
//!
//! The feed is behind the state, not a part of it: a replica that lost some of
//! it, or that took another's state, begins it anew, and says since when it
//! holds all. It opens at the first command, or the first who asks for it,
//! since the first state of a shard may lie elsewhere until then.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use oleaph_shard::ShardStateOn;
use oleaph_storage::{Deadline, Keys, Recording};
use oleaph_wal::Flusher;

use crate::done::Done;
use crate::{Error, Feed, Forgotten, Look};

/// How long what a shard changed is kept, while there is room.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Keeps what each version changes, or does not.
#[derive(Debug)]
pub struct Recorder {
    dir: PathBuf,
    kept: Kept,
}

#[derive(Debug)]
enum Kept {
    /// The files were not looked at yet.
    Unopened,
    /// The space does not ask for it.
    Nothing,
    Changes(Box<Feed>),
}

/// A state whose changes are recorded: whether it is the first state of its
/// shard, to which nothing was done, or went on from one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Age {
    /// Nothing was done to it.
    First,
    /// Something may have been.
    Later,
}

impl Recorder {
    /// The one whose files are in `dir`.
    #[must_use]
    pub const fn at(dir: PathBuf) -> Self {
        let kept = Kept::Unopened;
        Self { dir, kept }
    }

    /// Gets ready for the next command, on `state`, of that `age`.
    ///
    /// # Errors
    ///
    /// When its files cannot be read or written.
    pub fn ready<M: Keys>(&mut self, state: &ShardStateOn<M>, age: Age) -> Result<(), Error> {
        self.feed(state, age).map(drop)
    }

    /// Takes in `done`, what each command did since that came to `state`.
    ///
    /// # Errors
    ///
    /// When it cannot be written.
    pub fn note<M: Keys>(
        &mut self,
        state: &ShardStateOn<M>,
        done: impl IntoIterator<Item = Done>,
    ) -> Result<(), Error> {
        let is_kept = state.kv().recording() == Recording::Changes;
        let Kept::Changes(feed) = &mut self.kept else {
            if is_kept {
                // From here on.
                self.kept = Kept::Unopened;
                let _feed = self.feed(state, Age::Later)?;
            }
            return Ok(());
        };
        if !is_kept {
            self.kept = Kept::Nothing;
            return self.clear();
        }
        done.into_iter().try_for_each(|done| done.note_in(feed))
    }

    /// Has it look at its files again: the state was replaced.
    pub fn lose(&mut self) {
        self.kept = Kept::Unopened;
    }

    /// What `state`, of that `age`, changed after `after` up to `until`:
    /// `None` when that is not kept.
    ///
    /// # Errors
    ///
    /// When its files cannot be read or written.
    pub fn look<M: Keys>(
        &mut self,
        (state, age): (&ShardStateOn<M>, Age),
        (after, until): (Deadline, Deadline),
    ) -> Result<Option<Result<Look, Forgotten>>, Error> {
        let feed = self.feed(state, age)?;
        feed.map(|feed| feed.look(after, until)).transpose()
    }

    /// What writes to the disk what is not there yet: most of what
    /// [`Self::store`] does, without holding the replica up.
    ///
    /// # Errors
    ///
    /// When it cannot be written, or the system has no more files to give.
    pub fn flusher(&mut self) -> Result<Option<Flusher>, Error> {
        match &mut self.kept {
            Kept::Changes(feed) => feed.flusher().map(Some),
            Kept::Unopened | Kept::Nothing => Ok(None),
        }
    }

    /// Has all of it on the disk before `state` is, and forgets what is too
    /// old.
    ///
    /// # Errors
    ///
    /// When it cannot be written.
    pub fn store<M: Keys>(&mut self, state: &ShardStateOn<M>) -> Result<(), Error> {
        if let Kept::Changes(feed) = &mut self.kept {
            let (version, clock) = (state.kv().version(), state.kv().now());
            feed.sync(version, clock)?;
            feed.forget(clock.ago(DAY))?;
        }
        Ok(())
    }

    /// The feed of `state`, of that `age`, if it is kept.
    fn feed<M: Keys>(
        &mut self,
        state: &ShardStateOn<M>,
        age: Age,
    ) -> Result<Option<&mut Feed>, Error> {
        if matches!(self.kept, Kept::Unopened) {
            self.kept = if state.kv().recording() == Recording::Changes {
                Kept::Changes(Box::new(self.open(state, age)?))
            } else {
                self.clear()?;
                Kept::Nothing
            };
        }
        Ok(match &mut self.kept {
            Kept::Changes(feed) => Some(feed),
            Kept::Unopened | Kept::Nothing => None,
        })
    }

    fn open<M: Keys>(&self, state: &ShardStateOn<M>, age: Age) -> Result<Feed, Error> {
        let since = match age {
            // Nothing committed here before: what did, did on the shard that
            // it was split off.
            Age::First => Deadline::ZERO,
            Age::Later => state.kv().now(),
        };
        let open = || Feed::open(&self.dir, state.kv().version(), since);
        open().or_else(|_damaged| {
            self.clear()?;
            open()
        })
    }

    /// Removes its files.
    fn clear(&self) -> Result<(), Error> {
        match std::fs::remove_dir_all(&self.dir) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(Error::Entry(error)),
            Ok(()) | Err(_) => Ok(()),
        }
    }
}
