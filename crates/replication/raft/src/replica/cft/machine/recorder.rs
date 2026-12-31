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

use oleaph_feed::{Act, Entry, Feed, Forgotten, Look};
use oleaph_shard::ShardStateOn;
use oleaph_storage::{AnyMedium, Deadline, Noted, Recording, Version};
use oleaph_wal::Flusher;

use crate::error::{Error, Result};

/// How long what a shard changed is kept, while there is room.
const DAY: Duration = Duration::from_hours(24);

/// Keeps what each version changes, or does not.
#[derive(Debug)]
pub(super) struct Recorder {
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
pub(super) enum Age {
    First,
    Later,
}

/// What a command does, as it applies.
#[derive(Debug, Default)]
pub(super) struct Acts {
    acts: Vec<Act>,
    keys: Keys,
}

/// Whether a command had keys change hands between the shards of the space:
/// neither they nor the graph beside them changed then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Keys {
    #[default]
    Stayed,
    Handed,
}

impl Acts {
    /// Takes in what applying the command changed.
    pub(super) fn noted(&mut self, noted: Noted<'_>) {
        if let Noted::Put(key, stored) = noted {
            let key = key.to_vec();
            self.acts.push(match stored {
                Some(stored) => Act::Put {
                    key,
                    value: stored.value().to_vec(),
                    lifetime: stored.lifetime(),
                },
                None => Act::Removed(key),
            });
        } else if let Noted::Handed(_) = noted {
            self.keys = Keys::Handed;
        }
    }
}

type State = ShardStateOn<AnyMedium>;

impl Recorder {
    /// The one whose files are in `dir`.
    pub(super) const fn at(dir: PathBuf) -> Self {
        let kept = Kept::Unopened;
        Self { dir, kept }
    }

    /// What the next command, on `state`, of that `age`, is to tell what it
    /// does; `None` when that is not kept.
    pub(super) fn begin(&mut self, state: &State, age: Age) -> Result<Option<Acts>> {
        Ok(self.feed(state, age)?.map(|_| Acts::default()))
    }

    /// Takes in `acts`, what the command that made `state` did after the
    /// version `before`.
    pub(super) fn end(&mut self, state: &State, before: Version, acts: Option<Acts>) -> Result<()> {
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
        let Acts { mut acts, keys } = acts.unwrap_or_default();
        let (version, clock) = (state.kv().version(), state.kv().now());
        if keys == Keys::Stayed {
            let Some(deeds) = state.deeds(before) else {
                return Ok(feed.begin(version, clock)?);
            };
            acts.extend(deeds.into_iter().map(Act::Graph));
        }
        if !acts.is_empty() {
            let entry = Entry::new(version, state.kv().made_at(), acts);
            feed.note(entry, clock)?;
        }
        Ok(())
    }

    /// Has it look at its files again: the state was replaced.
    pub(super) fn lose(&mut self) {
        self.kept = Kept::Unopened;
    }

    /// What `state`, of that `age`, changed after `after` up to `until`:
    /// `None` when that is not kept.
    pub(super) fn look(
        &mut self,
        (state, age): (&State, Age),
        (after, until): (Deadline, Deadline),
    ) -> Result<Option<std::result::Result<Look, Forgotten>>> {
        let feed = self.feed(state, age)?;
        Ok(feed.map(|feed| feed.look(after, until)))
    }

    /// What writes to the disk what is not there yet: most of what
    /// [`Self::store`] does, without holding the replica up.
    pub(super) fn flusher(&self) -> io::Result<Option<Flusher>> {
        match &self.kept {
            Kept::Changes(feed) => feed.flusher().map(Some),
            Kept::Unopened | Kept::Nothing => Ok(None),
        }
    }

    /// Has all of it on the disk before `state` is, and forgets what is too
    /// old.
    pub(super) fn store(&mut self, state: &State) -> Result<()> {
        if let Kept::Changes(feed) = &mut self.kept {
            let (version, clock) = (state.kv().version(), state.kv().now());
            feed.sync(version, clock)?;
            feed.forget(clock.ago(DAY))?;
        }
        Ok(())
    }

    /// The feed of `state`, of that `age`, if it is kept.
    fn feed(&mut self, state: &State, age: Age) -> Result<Option<&mut Feed>> {
        if let Kept::Unopened = self.kept {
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

    fn open(&self, state: &State, age: Age) -> Result<Feed> {
        let since = match age {
            // Nothing committed here before: what did, did on the shard that
            // it was split off.
            Age::First => Deadline::ZERO,
            Age::Later => state.kv().now(),
        };
        let open = || Feed::open(&self.dir, state.kv().version(), since);
        open().or_else(|_damaged| {
            self.clear()?;
            Ok(open()?)
        })
    }

    /// Removes its files.
    fn clear(&self) -> Result<()> {
        match std::fs::remove_dir_all(&self.dir) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(Error::Io(error)),
            Ok(()) | Err(_) => Ok(()),
        }
    }
}
