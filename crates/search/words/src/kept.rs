//! The indexes that a node keeps of one shard.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_client::{Fit, Wording};
use oleaph_gql::{Among, Population};
use oleaph_graph::GlobalVertexId;
use oleaph_index::{Counting, Encoder, Index, IndexError};
use oleaph_net::{Replica, Told};
use oleaph_raft::Following;
use oleaph_shard::Shard;
use oleaph_storage::{End, Span, Version};
use parking_lot::{Mutex, MutexGuard};

use crate::read::{Documents, Round, Unread, document_of, documents, filter, round, vertex_of};

/// Why it is not told how well texts go with words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Unscored {
    /// This node still reads the texts of the shard.
    #[error("the texts of the shard are still being read")]
    Unbuilt,
    /// The state or the index could not be read. The next round starts over.
    #[error("the words of the texts of the shard could not be read")]
    Failed,
}

/// The indexes of one shard's texts.
#[derive(Debug)]
pub(crate) struct Kept {
    /// Where each is saved, by its number.
    dir: PathBuf,
    /// Held while they take what the replica changed, which is told once.
    turn: Mutex<()>,
    shelf: Mutex<Shelf>,
}

#[derive(Debug, Default)]
struct Shelf {
    standing: Standing,
    /// Those that have a text, by their number.
    indexes: BTreeMap<u32, Arc<Index>>,
}

/// Whether the indexes know of every text of the shard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Standing {
    /// Some may be left to read.
    #[default]
    Behind,
    /// They have what the replica had at the last round.
    Settled,
}

impl From<Unread> for Unscored {
    fn from(_: Unread) -> Self {
        Self::Failed
    }
}

impl From<IndexError> for Unscored {
    fn from(_: IndexError) -> Self {
        Self::Failed
    }
}

impl Kept {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            turn: Mutex::default(),
            shelf: Mutex::default(),
        }
    }

    /// Has the indexes take what `replica` changed since the last round.
    pub(crate) fn keep_up(&self, replica: &Replica) -> Result<(), Unscored> {
        let turn = self.turn.lock();
        match self.follow(replica, &turn)? {
            Round::Changed(at, _, documents) => self.change(at, documents, &turn),
            Round::Any(at) => self.settle(replica, at, &turn),
        }
        .inspect_err(|_| self.fall_behind())
    }

    /// The answer to `wording` as of what `replica` applied.
    pub(crate) fn score(&self, replica: &Replica, wording: &Wording) -> Result<Told, Unscored> {
        // Nothing waits for a round that reads every text.
        self.standing()?;
        let shard = self.catch_up(replica)?;
        let Some(scoring) = wording.asked_of(&shard) else {
            return Ok(Told::Elsewhere(shard));
        };
        let held = self.shelf.lock().indexes.get(&scoring.index.get()).cloned();
        let Some(held) = held else {
            return Ok(Told::Fits(Vec::new()));
        };
        let words = &scoring.words;
        let (seen, only, is_so);
        let counting = match &scoring.counted {
            Population::All => Counting::All,
            Population::Only(vertices) => {
                seen = documents_of(vertices);
                only = keys(&seen);
                Counting::These(&only)
            }
            Population::Where(criterion) => {
                is_so = filter(criterion).ok_or(Unscored::Failed)?;
                Counting::Where(&is_so)
            }
        };
        let fits = |among| held.fits(words, among, counting);
        let fits = match &scoring.among {
            Among::Best(most) => {
                let most = usize::try_from(*most).unwrap_or(usize::MAX);
                fits(oleaph_index::Among::Best(most))
            }
            Among::These(vertices) => {
                let these = documents_of(vertices);
                fits(oleaph_index::Among::These(&keys(&these)))
            }
        };
        let fits = self.read(scoring.index.get(), &held, fits)?.into_iter();
        let fits = fits.filter_map(|(name, score)| Some(Fit::new(vertex_of(&name)?, score)));
        Ok(Told::Fits(fits.collect()))
    }

    /// Has the indexes take what `replica` changed since the last round, unless
    /// every text is to be read. The shard as it was then.
    fn catch_up(&self, replica: &Replica) -> Result<Shard, Unscored> {
        let turn = self.turn.lock();
        let caught_up = match self.follow(replica, &turn)? {
            Round::Changed(at, shard, documents) => {
                self.change(at, documents, &turn).map(|()| shard)
            }
            Round::Any(_) => Err(Unscored::Unbuilt),
        };
        drop(turn);
        caught_up.inspect_err(|_| self.fall_behind())
    }

    /// Merges what the rounds left behind.
    pub(crate) fn tidy(&self) {
        self.each(Index::tidy);
    }

    /// Saves the indexes.
    pub(crate) fn save(&self) {
        self.each(Index::save);
    }

    /// Does `work` on each index. What failed is as it was, or lost.
    fn each(&self, work: impl Fn(&Index) -> Result<(), IndexError>) {
        for (id, index) in self.indexes() {
            if work(&index).is_err_and(|error| error.is_damage()) {
                self.lose(id, &index);
            }
        }
    }

    /// What came of work with `index`, whose number is `id`. After a failure the
    /// next round reads every text again, into a new index if this one is
    /// damaged.
    fn read<T>(
        &self,
        id: u32,
        index: &Arc<Index>,
        came: Result<T, IndexError>,
    ) -> Result<T, Unscored> {
        Ok(came.inspect_err(|error| {
            self.fall_behind();
            if error.is_damage() {
                self.lose(id, index);
            }
        })?)
    }

    /// Drops `index`, whose number is `id`, damaged as it is.
    fn lose(&self, id: u32, index: &Arc<Index>) {
        let mut made = self.shelf.lock();
        if made
            .indexes
            .get(&id)
            .is_some_and(|held| Arc::ptr_eq(held, index))
        {
            drop(made.indexes.remove(&id));
            made.standing = Standing::Behind;
        }
        drop(made);
        // What is left of it is damaged too, and opens as such.
        drop(index.remove());
    }

    /// Those that are held, by their number.
    fn indexes(&self) -> BTreeMap<u32, Arc<Index>> {
        self.shelf.lock().indexes.clone()
    }

    /// Whether every text was read.
    fn standing(&self) -> Result<(), Unscored> {
        let standing = self.shelf.lock().standing;
        match standing {
            Standing::Settled => Ok(()),
            Standing::Behind => Err(Unscored::Unbuilt),
        }
    }

    /// Something was left out: the next round reads every text again.
    fn fall_behind(&self) {
        self.shelf.lock().standing = Standing::Behind;
    }

    /// What `replica` changed since the last round that took all.
    fn follow(&self, replica: &Replica, _turn: &MutexGuard<'_, ()>) -> Result<Round, Unscored> {
        if self.shelf.lock().standing == Standing::Behind {
            replica.unfollow_changes(Following::Words);
        }
        let taken = replica.follow_changes(Following::Words, round);
        Ok(taken.inspect_err(|_| self.fall_behind())?)
    }

    /// Takes what became of `documents` until version `at`.
    fn change(
        &self,
        at: Version,
        documents: Documents,
        _turn: &MutexGuard<'_, ()>,
    ) -> Result<(), Unscored> {
        for (id, changes) in documents {
            let index = self.index(id)?;
            let _applied = self.read(id, &index, index.apply(at, changes))?;
            self.clear(id, &index);
        }
        Ok(())
    }

    /// Has the indexes hold every text of the shard of `replica`, which was
    /// at version `at` when the changes that later rounds take began.
    fn settle(
        &self,
        replica: &Replica,
        at: Version,
        _turn: &MutexGuard<'_, ()>,
    ) -> Result<(), Unscored> {
        self.fall_behind();
        let mut all = Documents::new();
        let mut next = Some(Vec::new());
        while let Some(span) = next.take().and_then(|from| Span::new(from, End::Unbounded)) {
            let looked = replica.words_in(&span).map_err(|_| Unscored::Failed)?;
            for (id, some) in replica.read_local(|state| documents(state, &looked.keys))? {
                all.entry(id).or_default().extend(some);
            }
            next = looked.next;
        }
        let mut known = saved(&self.dir);
        known.extend(self.indexes().into_keys());
        for id in known {
            let _none = all.entry(id).or_default();
        }
        for (id, documents) in all {
            let index = self.index(id)?;
            let there = documents.into_iter();
            let there = there.filter_map(|(name, document)| Some((name, document?)));
            self.read(id, &index, index.settle(at, there))?;
            self.clear(id, &index);
        }
        self.shelf.lock().standing = Standing::Settled;
        Ok(())
    }

    /// The index whose number is `id`: the one that is held or saved, or an
    /// empty one.
    fn index(&self, id: u32) -> Result<Arc<Index>, Unscored> {
        if let Some(held) = self.shelf.lock().indexes.get(&id) {
            return Ok(Arc::clone(held));
        }
        let opened = Index::open(Encoder::Lexical, &self.dir.join(id.to_string()))?;
        let index = Arc::new(opened);
        drop(self.shelf.lock().indexes.insert(id, Arc::clone(&index)));
        Ok(index)
    }

    /// Drops `index`, whose number is `id`, if there is no word in it.
    fn clear(&self, id: u32, index: &Index) {
        if index.is_empty() {
            drop(self.shelf.lock().indexes.remove(&id));
            // What stays is empty when it is opened again, or settled then.
            drop(index.remove());
        }
    }
}

/// What the documents of `vertices` are called.
fn documents_of(vertices: &[GlobalVertexId]) -> Vec<Vec<u8>> {
    vertices.iter().copied().map(document_of).collect()
}

fn keys(documents: &[Vec<u8>]) -> BTreeSet<&[u8]> {
    documents.iter().map(Vec::as_slice).collect()
}

/// The numbers of the indexes saved in `dir`.
fn saved(dir: &Path) -> BTreeSet<u32> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Kept, Unscored};

    #[test]
    fn who_asks_before_every_text_was_read_does_not_wait_for_it() {
        let kept = Kept::new("nowhere".into());
        assert_eq!(kept.standing(), Err(Unscored::Unbuilt));
    }
}
