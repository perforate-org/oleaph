//! The parts an index holds: what was deleted from each since it was
//! written, and merging several into one.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use blake3::Hash;
use concorde_segment::{CorruptSegment, DeletedDocs, Deletions as _, Key, View, merge};
use sextant_index::U4Row;

use super::docids::Docids;
use super::error::IndexError;
use super::folder::{FileId, Folder, Listed};
use super::key;
use super::part::{Kept, Part, Passage};
use super::stored::{Section, Stored};
use super::tiers::Fill;
use crate::filter::Filter;

/// A part, its passages deleted since it was written, and the file it is
/// in, when it is in one.
#[derive(Debug, Clone)]
pub(super) struct Held {
    part: Arc<Part>,
    deleted: Arc<DeletedDocs>,
    file: Option<FileId>,
}

impl Held {
    pub(super) fn new(part: Part) -> Self {
        Self {
            part: Arc::new(part),
            deleted: Arc::default(),
            file: None,
        }
    }

    /// The part in the file `file`, less the passages in `deleted`.
    pub(super) fn filed(part: Part, (file, deleted): Listed) -> Self {
        let count = part.count();
        let docids = deleted.iter().flat_map(|run| run.start..run.end.min(count));
        Self {
            part: Arc::new(part),
            deleted: Arc::new(docids.collect()),
            file: Some(file),
        }
    }

    /// What a save lists of it; `None` while it is in memory alone.
    pub(super) fn listed(&self) -> Option<Listed> {
        Some((self.file?, self.deleted()))
    }

    pub(super) const fn is_filed(&self) -> bool {
        self.file.is_some()
    }

    /// The keys of the passages `docids`.
    pub(super) fn keys_of(&self, docids: &[u32]) -> Result<Vec<Key>, CorruptSegment> {
        self.words().segment().keys_of(docids)
    }

    pub(super) fn passage(&self, docid: u32) -> Passage<'_> {
        self.part.passage(docid)
    }

    /// Whether `other` holds the same part, whatever was deleted from each.
    fn is_of(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.part, &other.part)
    }

    /// The part's words, less the deleted passages.
    fn words(&self) -> View<'_, Section> {
        self.part.words(&*self.deleted)
    }

    /// The live passages whose documents `filter` holds of.
    pub(super) fn matching(&self, filter: &Filter) -> Result<Docids, IndexError> {
        Ok(self.part.matching(filter)?.without(&self.deleted()))
    }

    /// The words of its live passages, or of those `among` them.
    pub(super) fn words_among<'a>(&'a self, among: Option<&'a Docids>) -> View<'a, Section> {
        among.map_or_else(|| self.words(), |among| self.part.words(among))
    }

    /// How many of its passages are live and how many deleted.
    pub(super) fn fill(&self) -> Fill {
        let deleted = self.deleted.len();
        let size = |count: u32| usize::try_from(count).unwrap_or(usize::MAX);
        Fill::new(
            size(self.part.count().saturating_sub(deleted)),
            size(deleted),
        )
    }

    /// The docids of its live passages, in order.
    pub(super) fn live(&self) -> impl Iterator<Item = u32> {
        (0..self.part.count()).filter(|&docid| self.is_live(docid))
    }

    fn is_live(&self, docid: u32) -> bool {
        !self.deleted.is_deleted(docid)
    }

    /// The runs of docids deleted.
    fn deleted(&self) -> Vec<Range<u32>> {
        let mut runs = Vec::new();
        let mut next = Some(0);
        while let Some((at, live)) = next.and_then(|at| Some((at, self.deleted.live_run(at)?))) {
            if at < *live.start() {
                runs.push(at..*live.start());
            }
            next = live.end().checked_add(1);
        }
        runs
    }

    /// The live documents at `keys` it holds, each with the hash of its value.
    pub(super) fn values_at<'k>(
        &self,
        keys: &BTreeSet<&'k [u8]>,
    ) -> Result<Vec<(&'k [u8], Hash)>, IndexError> {
        let values = self.part.values_at(keys)?.into_iter();
        Ok(values
            .filter(|&(_, docid, _)| self.is_live(docid))
            .map(|(key, _, value)| (key, value))
            .collect())
    }

    /// The live passages of the documents at `keys`, as they were cut.
    pub(super) fn cut_at(&self, keys: &BTreeSet<&[u8]>) -> Result<Vec<Kept>, IndexError> {
        let mut docids = self.part.passages_at(keys)?;
        docids.retain(|&docid| self.is_live(docid));
        docids.sort_unstable();
        self.keys_of(&docids)?
            .into_iter()
            .zip(docids)
            .map(|(key, docid)| {
                let passage = self.passage(docid);
                let vector = passage.vector()?.map(Cow::into_owned);
                Ok((key.to_vec(), passage.record()?, vector))
            })
            .collect()
    }

    /// The docid and the code of the embedding of each of its live passages
    /// that has one, or of each of those `among` them.
    pub(super) fn codes_among<'a>(
        &'a self,
        among: Option<&'a Docids>,
    ) -> impl Iterator<Item = (u32, U4Row<'a>)> {
        self.part.codes().filter(move |&(docid, _)| {
            among.map_or_else(|| self.is_live(docid), |among| among.contains(docid))
        })
    }

    /// The keys of the documents of its first `most` live passages that are
    /// not embedded.
    pub(super) fn unembedded(&self, most: usize) -> Result<BTreeSet<Vec<u8>>, CorruptSegment> {
        let docids: Vec<u32> = self
            .live()
            .filter(|&docid| !self.passage(docid).is_embedded())
            .take(most)
            .collect();
        Ok(self
            .keys_of(&docids)?
            .iter()
            .filter_map(|key| Some(key::split(key)?.0.to_vec()))
            .collect())
    }

    /// The key and docid of each of its live passages, in order.
    fn live_keys(&self) -> Result<Vec<(Key, u32)>, CorruptSegment> {
        let docids: Vec<u32> = self.live().collect();
        Ok(self.keys_of(&docids)?.into_iter().zip(docids).collect())
    }

    /// The keys of its live documents.
    pub(super) fn documents(&self) -> Result<Vec<Vec<u8>>, CorruptSegment> {
        Ok(self
            .live_keys()?
            .iter()
            .filter_map(|(key, _)| key::split(key))
            .filter(|&(_, number)| number == 0)
            .map(|(document, _)| document.to_vec())
            .collect())
    }

    /// It without the documents at `keys`.
    pub(super) fn without(&self, keys: &BTreeSet<&[u8]>) -> Result<Self, IndexError> {
        Ok(self.less(self.part.passages_at(keys)?))
    }

    /// It with the passages `docids` deleted too.
    fn less(&self, docids: impl IntoIterator<Item = u32>) -> Self {
        let mut deleted = Arc::clone(&self.deleted);
        for docid in docids {
            Arc::make_mut(&mut deleted).insert(docid);
        }
        Self {
            deleted,
            ..self.clone()
        }
    }
}

/// Several parts written as one, to take their place in the index.
#[derive(Debug)]
pub(super) struct Merged {
    inputs: Vec<Held>,
    /// The part written, and the input and docid each of its passages came
    /// from; `None` when the inputs had no live passage.
    output: Option<(Held, Vec<(usize, u32)>)>,
}

impl Merged {
    /// The live passages of `inputs` as one part, in a file of `folder` if
    /// given, or else in memory.
    pub(super) fn of(inputs: Vec<Held>, folder: Option<&Folder>) -> Result<Self, IndexError> {
        let mut from: Vec<(Key, (usize, u32))> = Vec::new();
        for (input, held) in inputs.iter().enumerate() {
            let live = held.live_keys()?.into_iter();
            from.extend(live.map(|(key, docid)| (key, (input, docid))));
        }
        if from.is_empty() {
            return Ok(Self {
                inputs,
                output: None,
            });
        }
        // The merged segment numbers its documents in the keys' order.
        from.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let origins: Vec<(usize, u32)> = from.into_iter().map(|(_, origin)| origin).collect();
        let views: Vec<View<'_, Section>> = inputs.iter().map(Held::words).collect();
        let words = merge(&views)?;
        let passages = origins
            .iter()
            .filter_map(|&(input, docid)| Some(inputs.get(input)?.passage(docid)));
        let output = if let Some(folder) = folder {
            let (part, file) = folder.put(|out| Part::write(out, &words, passages))?;
            Held::filed(part, (file, Vec::new()))
        } else {
            let mut image = Vec::new();
            Part::write(&mut image, &words, passages)?;
            Held::new(Part::open(Stored::Memory(image))?)
        };
        Ok(Self {
            inputs,
            output: Some((output, origins)),
        })
    }

    /// `parts` with the merged one in place of those it was made of, less
    /// the passages deleted from them since.
    pub(super) fn replace(self, parts: &[Held]) -> Vec<Held> {
        let now: Vec<Option<&Held>> = self
            .inputs
            .iter()
            .map(|input| parts.iter().find(|held| held.is_of(input)))
            .collect();
        let mut kept: Vec<Held> = parts
            .iter()
            .filter(|held| self.inputs.iter().all(|input| !held.is_of(input)))
            .cloned()
            .collect();
        if let Some((merged, origins)) = self.output {
            let gone = (0..).zip(origins).filter_map(|(docid, (input, was))| {
                let held = now.get(input).copied().flatten()?;
                (!held.is_live(was)).then_some(docid)
            });
            kept.push(merged.less(gone));
        }
        kept
    }
}

#[cfg(test)]
mod tests {
    use blake3::Hash;

    use super::Held;
    use crate::facts::Facts;
    use crate::index::part::{Cut, Part};

    #[test]
    fn deleted_passages_are_told_as_runs() {
        let mut documents = Cut::default();
        for n in 0..8 {
            let value = (Hash::from_bytes([n; 32]), Facts::default());
            documents.add(&[n], value, vec!["ship".to_owned()]).unwrap();
        }
        let held = Held::new(Part::of(documents).unwrap().unwrap());
        assert_eq!(held.deleted(), []);
        assert_eq!(held.less([0, 1, 4, 7]).deleted(), [0..2, 4..5, 7..8]);
        let all = held.less(0..8).deleted();
        assert!(matches!(&*all, [run] if *run == (0..8)), "{all:?}");
    }
}
