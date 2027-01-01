//! The indexes that a node keeps of one shard.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_client::{Fit, Fits, Wording};
use oleaph_data::{Likeness, Reading};
use oleaph_feed::{Followable, Followed, Following, Legible, Unread};
use oleaph_gql::{Among, Look, Population, Scoring, Topic, score_of};
use oleaph_graph::GlobalVertexId;
use oleaph_index::{Counting, Embedded, Encoder, Filter, Glimpse, Index, IndexError, Measure};
use oleaph_net::Told;
use oleaph_shard::Shard;
use oleaph_storage::{Abort, Deadline, End, Span, Unsettled, Version};
use parking_lot::Mutex;

use crate::model::Model;
use crate::past::Past;
use crate::read::{Documents, document_of, documents, filter, vertex_of};

/// Why it is not told how well texts go with words.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Unscored {
    /// This node still reads the texts of the shard.
    #[error("the texts of the shard are still being read")]
    Unbuilt,
    /// This node has no model to tell what texts mean.
    #[error("this node has no model that embeds texts (--embedder)")]
    Modelless,
    /// The model of this node does not rank again.
    #[error("RERANK takes a model with a late-interaction head, which this node has not")]
    Headless,
    /// The model makes nothing of what is asked for.
    #[error("the model could not embed the text that is searched for")]
    Meaningless,
    /// It cannot tell what was as of the moment, as first comes another
    /// transaction, if any.
    #[error("{0}")]
    Unsettled(Unsettled, Option<Abort>),
    /// What is asked for is no vector of such an index.
    #[error("the vectors of the index have another length")]
    Unlike,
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
    /// Held while they take what the replica changed, which is told once: what
    /// they took lately.
    turn: Mutex<Past>,
    made: Mutex<Shelf>,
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

/// What a round takes.
#[derive(Debug)]
enum Round {
    /// These documents changed.
    Changed(Changes),
    /// Any may have, until this version, when this was the shard's clock.
    Any(Version, Deadline),
}

/// What changed between two rounds.
#[derive(Debug)]
struct Changes {
    /// Until this version.
    at: Version,
    /// The shard's clock then.
    clock: Deadline,
    /// This was the shard then.
    shard: Shard,
    /// The entries that changed.
    keys: Vec<Vec<u8>>,
    /// What they tell of then.
    documents: Documents,
    /// Whether the shard told then of what was as of the moment asked for.
    settled: Result<(), Unscored>,
}

/// As of when something is asked.
#[derive(Debug, Clone, Copy)]
struct Time {
    moment: Deadline,
    /// Nothing more commits by then.
    pledged: Deadline,
}

impl Time {
    /// Whether `state` tells what was then.
    fn settled(self, state: &dyn Legible) -> Result<(), Unscored> {
        state
            .settled(self.moment, self.pledged)
            .map_err(|why| Unscored::Unsettled(why, state.held_before(self.moment)))
    }

    /// What `state` held at `key` then.
    fn get(self, state: &dyn Legible, key: &[u8]) -> Result<Option<Vec<u8>>, Unscored> {
        let then = state.get_as_of(key, (self.moment, self.pledged))?;
        then.map_err(|why| Unscored::Unsettled(why, None))
    }
}

/// An index as it is looked at, which is that of the time asked about.
#[derive(Debug)]
struct Seen {
    index: Arc<Index>,
    then: Glimpse,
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
    fn from(error: IndexError) -> Self {
        if matches!(error, IndexError::Unlike) {
            Self::Unlike
        } else {
            Self::Failed
        }
    }
}

impl Kept {
    pub(crate) fn new(dir: PathBuf, model: Arc<Model>) -> Self {
        Self {
            dir,
            model,
            turn: Mutex::new(Past::new(Deadline::ZERO)),
            made: Mutex::default(),
        }
    }

    /// Has the indexes take what `replica` changed since the last round.
    pub(crate) fn keep_up(&self, replica: &dyn Followable) -> Result<(), Unscored> {
        let mut past = self.turn.lock();
        match self.follow(replica, &mut past, None)? {
            Round::Changed(changes) => self.take(changes, &mut past).map(drop),
            Round::Any(at, clock) => self.settle(replica, (at, clock), &mut past),
        }
        .inspect_err(|_| self.fall_behind())
    }

    /// The answer to `wording` as of its moment, of what `replica` holds, where
    /// nothing more commits by `pledged`.
    pub(crate) fn score(
        &self,
        replica: &dyn Followable,
        wording: &Wording,
        pledged: Deadline,
    ) -> Result<Told, Unscored> {
        // Nothing waits for a round that reads every text.
        self.standing()?;
        let moment = wording.moment();
        let time = Time { moment, pledged };
        let mut past = self.turn.lock();
        let (shard, settled) = self.catch_up(replica, &mut past, time)?;
        let Some(scoring) = wording.asked_of(&shard) else {
            return Ok(Told::Elsewhere(shard));
        };
        let is_by_model = |look: &Look| look.topic.is_by_model();
        // What the model has not come to is in no index, whenever it was written:
        // these tell of now.
        let by_now = scoring.looks.iter().any(is_by_model);
        let model = by_now.then(|| self.model.digest().ok_or(Unscored::Modelless));
        let model = model.transpose()?;
        if !scoring.looks.iter().all(is_by_model) {
            settled?;
        }
        let seen = scoring.looks.iter().map(|look| {
            let id = look.index.get();
            if is_by_model(look) {
                Ok(self.now(id))
            } else {
                self.then(replica, id, &past, time)
            }
        });
        let seen = seen.collect::<Result<Vec<_>, _>>()?;
        drop(past);
        let fits = Fits::new(self.told(scoring, &seen)?);
        Ok(Told::Fits(match model {
            Some(model) => fits.by(model),
            None => fits,
        }))
    }

    /// What each look of `scoring` tells, in the index that is `seen` for it.
    fn told(&self, scoring: &Scoring, seen: &[Option<Seen>]) -> Result<Vec<Vec<Fit>>, Unscored> {
        let looks = || scoring.looks.iter().zip(seen);
        let tell = |among: &Among| {
            let told = looks().map(|(look, index)| {
                let of = (look, among, &scoring.counted);
                let index = index.as_ref();
                index.map_or_else(|| Ok(Vec::new()), |index| self.fits(of, index))
            });
            told.collect::<Result<Vec<_>, Unscored>>()
        };
        let told = tell(&scoring.among)?;
        let ([_, _, ..], Among::Best(_)) = (told.as_slice(), &scoring.among) else {
            return Ok(told);
        };
        // Each tells of the best of the others as well.
        let best = told.iter().flatten().map(|fit| fit.vertex());
        let best: BTreeSet<_> = best.collect();
        tell(&Among::These(best.into_iter().collect()))
    }

    /// The index whose number is `id` as it is; `None` where nothing is in it.
    fn now(&self, id: u32) -> Option<Seen> {
        let index = self.made.lock().indexes.get(&id).cloned()?;
        let then = index.glimpse();
        Some(Seen { index, then })
    }

    /// The index whose number is `id` as of `time`, of what `replica` held, which
    /// the indexes caught up with; `None` where nothing was in it. `past` tells
    /// what changed since.
    fn then(
        &self,
        replica: &dyn Followable,
        id: u32,
        past: &Past,
        time: Time,
    ) -> Result<Option<Seen>, Unscored> {
        let later = past.after(time.moment, id);
        let later = later.map_err(|why| Unscored::Unsettled(why, None))?;
        let now = self.now(id);
        if later.is_empty() {
            return Ok(now);
        }
        let mut were = Err(Unscored::Failed);
        replica.look(&mut |state| {
            were = documents(state.shard(), &later, |key| time.get(state, key));
        });
        let were = were?.remove(&id).unwrap_or_default();
        let index = if let Some(now) = now {
            now.index
        } else {
            let Some(encoder) = self.encoder(were.reading()) else {
                return Ok(None);
            };
            Arc::new(Index::new(encoder))
        };
        let then = self.read(id, &index, index.as_if(were.into_each()))?;
        Ok(Some(Seen { index, then }))
    }

    /// How well those `among` the vertices that are `counted` go with the topic of
    /// `look`, in the index that is `seen`.
    fn fits(
        &self,
        (look, among, counted): (&Look, &Among, &Population),
        seen: &Seen,
    ) -> Result<Vec<Fit>, Unscored> {
        let id = look.index.get();
        let then = &seen.then;
        // How near each is has nothing to do with the others: where some are known,
        // there need be none but these.
        let (these, most) = match among {
            Among::These(vertices) => (Some(documents_of(vertices)), vertices.len()),
            Among::Best(most) => (None, many(*most)),
        };
        let these = these.as_deref().map(keys);
        let counted_by = counted.vertices().map(documents_of);
        let only = counted_by.as_deref().map(keys);
        let is_so = counted.criterion();
        let is_so = is_so.map(|is_so| filter(is_so).ok_or(Unscored::Failed));
        let is_so = is_so.transpose()?;
        let counting = counting(only.as_ref(), is_so.as_ref());
        let near = |vector: &[f32], likeness: Likeness| {
            let measure = match likeness {
                Likeness::Cosine | Likeness::Dot => Measure::Dot,
                Likeness::Euclidean => Measure::Apart,
            };
            let both = only.as_ref().zip(these.as_ref());
            let both = both.map(|(one, other)| one.intersection(other).copied().collect());
            let some = both.as_ref().or(these.as_ref()).or(only.as_ref());
            let near = then.near(
                (vector, measure),
                most,
                self::counting(some, is_so.as_ref()),
            )?;
            let near = near.into_iter();
            Ok(near
                .map(|(name, near)| (name, score_of(likeness, near)))
                .collect())
        };
        let embedded = |text| {
            if self.is_embedded(id) {
                self.model.embed(text).ok_or(Unscored::Meaningless)
            } else {
                Err(Unscored::Unbuilt)
            }
        };
        let fits = match &look.topic {
            Topic::Words(words) => {
                let best = oleaph_index::Among::Best(most);
                let whom = these.as_ref().map_or(best, oleaph_index::Among::These);
                then.fits(words, whom, counting)
            }
            Topic::Meaning(text) => near(embedded(text)?.embedding(), Likeness::Cosine),
            Topic::Vector(vector, likeness) => near(&vector.numbers(), *likeness),
            Topic::Answer(_) if !self.model.tells_answers() => return Err(Unscored::Headless),
            Topic::Answer(text) => {
                // It is asked for of these alone.
                let these = these.unwrap_or_default();
                self.model
                    .answers(&*embedded(text)?, then, &these, counting)
            }
        };
        let fits = self.read(id, &seen.index, fits)?.into_iter();
        let fits = fits.filter_map(|(name, score)| Some(Fit::new(vertex_of(&name)?, score)));
        Ok(fits.collect())
    }

    /// Whether the index whose number is `id` was once embedded to the end.
    fn is_embedded(&self, id: u32) -> bool {
        self.made.lock().embedded.contains(&id)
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
        let mut kept = self.made.lock();
        let held = kept.indexes.get(&id);
        if held.is_some_and(|held| Arc::ptr_eq(held, index)) {
            let _first = kept.embedded.insert(id);
        }
    }

    /// Has the indexes take what `replica` changed since the last round, unless
    /// every text is to be read. The shard as it was then, and whether it told of
    /// what was as of `time`.
    fn catch_up(
        &self,
        replica: &dyn Followable,
        past: &mut Past,
        time: Time,
    ) -> Result<(Shard, Result<(), Unscored>), Unscored> {
        let caught_up = match self.follow(replica, past, Some(time))? {
            Round::Changed(changes) => self.take(changes, past),
            Round::Any(..) => Err(Unscored::Unbuilt),
        };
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
            // Of one that was not asked as it could be, nothing is wrong.
            if !matches!(error, IndexError::Unlike) {
                self.fall_behind();
            }
            if error.is_damage() {
                self.lose(id, index);
            }
        })?)
    }

    /// Drops `index`, whose number is `id`, damaged as it is.
    fn lose(&self, id: u32, index: &Arc<Index>) {
        let mut made = self.made.lock();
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
        self.made.lock().indexes.clone()
    }

    /// Whether every text was read.
    fn standing(&self) -> Result<(), Unscored> {
        let standing = self.made.lock().standing;
        match standing {
            Standing::Settled => Ok(()),
            Standing::Behind => Err(Unscored::Unbuilt),
        }
    }

    /// Something was left out: the next round reads every text again.
    fn fall_behind(&self) {
        self.made.lock().standing = Standing::Behind;
    }

    /// What `replica` changed since the last round that took all, and whether it
    /// tells of what was as of `time`, if that is asked. What nobody can ask
    /// about any more is forgotten of the `past`.
    fn follow(
        &self,
        replica: &dyn Followable,
        past: &mut Past,
        time: Option<Time>,
    ) -> Result<Round, Unscored> {
        if self.made.lock().standing == Standing::Behind {
            replica.unfollow(Following::Words);
        }
        let mut round = Err(Unread);
        replica.follow(Following::Words, &mut |state, followed| {
            past.forget(state);
            round = round_of(state, followed, time);
        });
        Ok(round.inspect_err(|_| self.fall_behind())?)
    }

    /// Has the indexes take `changes`, which the `past` tells of from then on.
    /// The shard as it was then, and whether it told of what was asked.
    fn take(
        &self,
        changes: Changes,
        past: &mut Past,
    ) -> Result<(Shard, Result<(), Unscored>), Unscored> {
        past.took(changes.clock, changes.keys);
        for (id, changed) in changes.documents {
            let Some(index) = self.index(id, changed.reading())? else {
                continue;
            };
            let _applied = self.read(id, &index, index.apply(changes.at, changed.into_each()))?;
            self.clear(id, &index);
        }
        Ok((changes.shard, changes.settled))
    }

    /// Has the indexes hold every text of the shard of `replica`, which was
    /// at version `at` and its clock at `clock` when the changes that later rounds
    /// take began.
    fn settle(
        &self,
        replica: &dyn Followable,
        (at, clock): (Version, Deadline),
        past: &mut Past,
    ) -> Result<(), Unscored> {
        self.fall_behind();
        *past = Past::new(clock);
        let mut all = Documents::new();
        let mut next = Some(Vec::new());
        while let Some(span) = next.take().and_then(|from| Span::new(from, End::Unbounded)) {
            let looked = replica.words_in(&span)?;
            let mut read = Err(Unread);
            replica.look(&mut |state| {
                read = documents(state.shard(), &looked.keys, |key| state.get(key));
            });
            for (id, some) in read? {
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
        self.made.lock().standing = Standing::Settled;
        Ok(())
    }

    /// The index whose number is `id`: the one that is held, or the one of such a
    /// `reading` that is saved, or an empty one. `None` where it is not held and
    /// nothing tells how it reads, or that takes a model that is not here.
    fn index(&self, id: u32, reading: Option<Reading>) -> Result<Option<Arc<Index>>, Unscored> {
        if let Some(held) = self.made.lock().indexes.get(&id) {
            return Ok(Some(Arc::clone(held)));
        }
        let Some(encoder) = self.encoder(reading) else {
            return Ok(None);
        };
        let index = Arc::new(Index::open(encoder, &self.dir_of(id))?);
        drop(self.made.lock().indexes.insert(id, Arc::clone(&index)));
        Ok(Some(index))
    }

    /// What makes an index of such a `reading`; `None` where nothing tells which, or
    /// it takes a model that is not here.
    fn encoder(&self, reading: Option<Reading>) -> Option<Encoder> {
        reading.and_then(|reading| self.model.encoder(reading))
    }

    /// Where the index whose number is `id` is saved.
    fn dir_of(&self, id: u32) -> PathBuf {
        self.dir.join(id.to_string())
    }

    /// Drops `index`, whose number is `id`, if there is no word in it.
    fn clear(&self, id: u32, index: &Index) {
        if index.is_empty() {
            let mut kept = self.made.lock();
            drop(kept.indexes.remove(&id));
            let _was = kept.embedded.remove(&id);
            drop(kept);
            // What stays is empty when it is opened again, or settled then.
            drop(index.remove());
        }
    }
}

/// What a round takes from `state`, of which `followed` changed, and whether that
/// tells of what was as of `time`, if that is asked.
fn round_of(state: &dyn Legible, followed: Followed, time: Option<Time>) -> Result<Round, Unread> {
    let (at, clock) = (state.version(), state.clock());
    let Followed::Keys(keys) = followed else {
        return Ok(Round::Any(at, clock));
    };
    let documents = documents(state.shard(), &keys, |key| state.get(key))?;
    Ok(Round::Changed(Changes {
        at,
        clock,
        shard: state.shard().clone(),
        keys,
        documents,
        settled: time.map_or(Ok(()), |time| time.settled(state)),
    }))
}

/// Those of the documents `only` that `is_so` holds of, as either says it.
const fn counting<'a>(
    only: Option<&'a BTreeSet<&'a [u8]>>,
    is_so: Option<&'a Filter>,
) -> Counting<'a> {
    match (only, is_so) {
        (None, None) => Counting::All,
        (Some(only), None) => Counting::These(only),
        (None, Some(is_so)) => Counting::Where(is_so),
        (Some(only), Some(is_so)) => Counting::Both(only, is_so),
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
