//! The indexes that a node keeps of one shard.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_client::{Fit, Fits, Wording};
use oleaph_data::Reading;
use oleaph_gql::{Among, Scoring, Topic};
use oleaph_graph::GlobalVertexId;
use oleaph_index::{Counting, Embedded, Index, IndexError};
use oleaph_net::{Replica, Told};
use oleaph_raft::Following;
use oleaph_shard::Shard;
use oleaph_storage::{End, Span, Version};
use parking_lot::{Mutex, MutexGuard};

use crate::model::Model;
use crate::read::{Documents, Round, Unread, document_of, documents, filter, round, vertex_of};

/// Why it is not told how well texts go with words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Unscored {
    /// This node still reads the texts of the shard.
    #[error("the texts of the shard are still being read")]
    Unbuilt,
    /// This node has no model to tell what texts mean.
    #[error("this node has no model that embeds texts (--embedder)")]
    Modelless,
    /// The model makes nothing of what is asked for.
    #[error("the model could not embed the text that is searched for")]
    Meaningless,
    /// The state or the index could not be read. The next round starts over.
    #[error("the words of the texts of the shard could not be read")]
    Failed,
}

/// The indexes of one shard's texts.
#[derive(Debug)]
pub(crate) struct Kept {
    /// Where each is saved, by its number.
    dir: PathBuf,
    model: Arc<Model>,
    /// Held while they take what the replica changed, which is told once.
    turn: Mutex<()>,
    shelf: Mutex<Shelf>,
}

#[derive(Debug, Default)]
struct Shelf {
    standing: Standing,
    /// Those that have a text or a vector, by their number.
    indexes: BTreeMap<u32, Arc<Index>>,
    /// Those of them that were once embedded to the end. What is written since is
    /// found when it is its turn.
    embedded: BTreeSet<u32>,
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
    pub(crate) fn new(dir: PathBuf, model: Arc<Model>) -> Self {
        Self {
            dir,
            model,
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
        let model = match &scoring.topic {
            Topic::Words(_) | Topic::Vector(_) => None,
            Topic::Meaning(_) => Some(self.model.digest().ok_or(Unscored::Modelless)?),
        };
        let fits = Fits::new(self.fits(scoring)?);
        Ok(Told::Fits(match model {
            Some(model) => fits.by(model),
            None => fits,
        }))
    }

    /// How well those that `scoring` asks about go with its topic.
    fn fits(&self, scoring: &Scoring) -> Result<Vec<Fit>, Unscored> {
        let id = scoring.index.get();
        let shelf = self.shelf.lock();
        let (held, is_embedded) = (
            shelf.indexes.get(&id).cloned(),
            shelf.embedded.contains(&id),
        );
        drop(shelf);
        let Some(held) = held else {
            return Ok(Vec::new());
        };
        let seen = scoring.counted.vertices().map(documents_of);
        let only = seen.as_deref().map(keys);
        let is_so = scoring.counted.criterion();
        let is_so = is_so.map(|is_so| filter(is_so).ok_or(Unscored::Failed));
        let is_so = is_so.transpose()?;
        let counting = match (&only, &is_so) {
            (None, None) => Counting::All,
            (Some(only), None) => Counting::These(only),
            (None, Some(is_so)) => Counting::Where(is_so),
            (Some(only), Some(is_so)) => Counting::Both(only, is_so),
        };
        let fits = match &scoring.topic {
            Topic::Words(words) => {
                let fits = |among| held.fits(words, among, counting);
                match &scoring.among {
                    Among::Best(most) => fits(oleaph_index::Among::Best(many(*most))),
                    Among::These(vertices) => {
                        let these = documents_of(vertices);
                        fits(oleaph_index::Among::These(&keys(&these)))
                    }
                }
            }
            Topic::Meaning(_) if !is_embedded => return Err(Unscored::Unbuilt),
            Topic::Meaning(text) => {
                let sought = self.model.embed(text).ok_or(Unscored::Meaningless)?;
                held.near(&sought, most_of(scoring), counting)
            }
            Topic::Vector(vector) => held.near(&vector.numbers(), most_of(scoring), counting),
        };
        let fits = self.read(id, &held, fits)?.into_iter();
        let fits = fits.filter_map(|(name, score)| Some(Fit::new(vertex_of(&name)?, score)));
        Ok(fits.collect())
    }

    /// Embeds some of the texts that are still to be.
    pub(crate) fn embed(&self) -> Embedded {
        let mut embedded = Embedded::All;
        for (id, index) in self.indexes() {
            match index.embed() {
                Ok(Embedded::Some) => embedded = Embedded::Some,
                Ok(Embedded::All) => self.end_embedding(id, &index),
                Err(error) if error.is_damage() => self.lose(id, &index),
                // It is tried again on the next round.
                Err(_) => {}
            }
        }
        embedded
    }

    /// Says that `index`, whose number is `id`, was embedded to the end.
    fn end_embedding(&self, id: u32, index: &Arc<Index>) {
        let mut shelf = self.shelf.lock();
        let held = shelf.indexes.get(&id);
        if held.is_some_and(|held| Arc::ptr_eq(held, index)) {
            let _first = shelf.embedded.insert(id);
        }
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
            let _was = made.embedded.remove(&id);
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
            let Some(index) = self.index(id, changes.reading())? else {
                continue;
            };
            let changes = changes.into_each();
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
            let Some(index) = self.index(id, documents.reading())? else {
                // Nothing is left of it, or nothing can be made of it here.
                drop(fs::remove_dir_all(self.dir_of(id)));
                continue;
            };
            let there = documents.into_each();
            let there = there.filter_map(|(name, document)| Some((name, document?)));
            self.read(id, &index, index.settle(at, there))?;
            self.clear(id, &index);
        }
        self.shelf.lock().standing = Standing::Settled;
        Ok(())
    }

    /// The index whose number is `id`: the one that is held, or the one of such a
    /// `reading` that is saved, or an empty one. `None` where it is not held and
    /// nothing tells how it reads, or that takes a model that is not here.
    fn index(&self, id: u32, reading: Option<Reading>) -> Result<Option<Arc<Index>>, Unscored> {
        if let Some(held) = self.shelf.lock().indexes.get(&id) {
            return Ok(Some(Arc::clone(held)));
        }
        let Some(encoder) = reading.and_then(|reading| self.model.encoder(reading)) else {
            return Ok(None);
        };
        let index = Arc::new(Index::open(encoder, &self.dir_of(id))?);
        drop(self.shelf.lock().indexes.insert(id, Arc::clone(&index)));
        Ok(Some(index))
    }

    /// Where the index whose number is `id` is saved.
    fn dir_of(&self, id: u32) -> PathBuf {
        self.dir.join(id.to_string())
    }

    /// Drops `index`, whose number is `id`, if there is no word in it.
    fn clear(&self, id: u32, index: &Index) {
        if index.is_empty() {
            let mut shelf = self.shelf.lock();
            drop(shelf.indexes.remove(&id));
            let _was = shelf.embedded.remove(&id);
            drop(shelf);
            // What stays is empty when it is opened again, or settled then.
            drop(index.remove());
        }
    }
}

/// How many `scoring` asks about at most.
fn most_of(scoring: &Scoring) -> usize {
    match &scoring.among {
        Among::Best(most) => many(*most),
        Among::These(vertices) => vertices.len(),
    }
}

fn many(most: u32) -> usize {
    usize::try_from(most).unwrap_or(usize::MAX)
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
    use std::sync::Arc;

    use oleaph_index::Encoder;

    use super::{Kept, Unscored};
    use crate::model::Model;

    #[test]
    fn who_asks_before_every_text_was_read_does_not_wait_for_it() {
        let kept = Kept::new("nowhere".into(), Arc::new(Model::new(Encoder::Lexical)));
        assert_eq!(kept.standing(), Err(Unscored::Unbuilt));
    }
}
