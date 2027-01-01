//! The index as of one version: what a search reads, whatever is written
//! meanwhile.

mod counted;
pub(super) mod fits;
pub(super) mod glimpse;
mod kept;
mod late;
pub(super) mod near;
mod phrased;

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, btree_map};
use std::sync::Arc;

use blake3::Hash;
use concorde_rank::Bm25Params;
use concorde_segment::{CorruptSegment, FieldPart, Run, View, best_in_runs, search_fields};
use oleaph_codec::DecodeError;
use oleaph_fuse::{Fusion, Share};
use oleaph_storage::{Span, Version};
use oleaph_terms::{Quoted, Words};
use sextant_index::U4Query;

use super::asked::Asked;
use super::dense::{Encoder, Probe, toward};
use super::docids::Docids;
use super::error::IndexError;
use super::folder::{Folder, Listed, Saved};
use super::fuse::{self, Scored};
use super::held::{Among, Held, Merged};
use super::part::measure::Measure;
use super::part::{Cut, Part, Record, STEMS, TITLE, Walk};
use super::scan::scored;
use super::stored::Section;
use super::tiers::{Fill, pick};
use crate::facts::{Field, TermSpan, Way};
use crate::filter::Filter;
use crate::found::{Facet, Found, Hit};
use crate::query::{Order, Query, Telling};
use crate::reader::Reader;
use counted::Counted;
use kept::{Kept, Place};
use phrased::holding;

/// The documents and the passages a search looks at in each ranking before
/// fusing them, at least.
const CANDIDATES: usize = 50;

/// How many of the best passages a [`Reader`] reads. Over 100 questions each
/// of MIRACL's English and Japanese and ESCI's American and Japanese
/// products, reading 10, 20 and 30 took nDCG@10 from 0.630 to 0.679, 0.701
/// and 0.708, of each document its first 700 characters.
const READ: usize = 30;

/// How long a text a [`Reader`] reads for a passage, at least, in characters,
/// if its document has as many.
const READ_CHARS: usize = 640;

/// How many passages, for each wanted, the codes of the embeddings pick for
/// the embeddings to rank. Twice as many hold all those wanted, as
/// [`part`](super::part) measured; four times as many rank as well as all do
/// once the query is moved [toward](LIKE) the best. Each is read from a file.
const PICKED: usize = 4;

/// How many of the best passages show what else to look for: the search looks
/// again, with the query's embedding moved [`toward`] theirs. They have words
/// that the query lacks, and are the kind of thing it asks for. Over 500
/// questions each, this took nDCG@10 from 0.534 to 0.545 on ESCI's American
/// products and from 0.559 to 0.567 on its Japanese ones, from 0.492 to 0.514
/// and from 0.501 to 0.506 with a typo, and moved it by 0.003 at most on
/// MIRACL's articles in either language.
const LIKE: usize = 5;

/// The passages that [`Snapshot::find`] ranks at first: as many for every
/// page of so many documents, so that each page goes on from the one before.
const RANKED: usize = 100;

/// Of the words that some document has, the share in fourths that another
/// must have to count as one that is asked for.
const FOURTHS: u16 = 3;

/// The documents of each part a search looks among: `None` for all that are
/// live.
type Within = Vec<Option<Among>>;

/// What a search looks for, and where.
#[derive(Debug)]
struct Sought<'a> {
    query: &'a str,
    within: &'a Within,
    /// The words of the documents within, by part.
    documents: Vec<View<'a, Section>>,
    asked: Asked,
}

/// The documents a search is of.
#[derive(Debug, Clone, Copy)]
pub(super) enum Scope<'a> {
    Everything,
    /// Those the filter holds of. The others still tell how rare a word is.
    Matching(&'a Filter),
    /// Those whose keys lie in the span, as if there were no others.
    Alone(&'a Span),
}

impl Scope<'_> {
    /// What of `held` to look among.
    fn within(self, held: &Held) -> Result<Option<Among>, IndexError> {
        Ok(match self {
            Self::Everything => None,
            Self::Matching(filter) => Some(held.matching(filter)?),
            Self::Alone(span) => Some(held.alone(span)?),
        })
    }
}

/// The parts of the index at a version. A document is live in one part at
/// most.
#[derive(Debug, Default)]
pub(super) struct Snapshot {
    parts: Vec<Held>,
    watermark: Version,
}

impl From<Saved> for Snapshot {
    fn from((watermark, parts): Saved) -> Self {
        let parts = parts
            .into_iter()
            .map(|(part, listed)| Held::filed(part, listed))
            .collect();
        Self { parts, watermark }
    }
}

/// A passage that a search by meaning looks at closely: the part it is in, its
/// docid and its embedding, as little-endian `f32`s.
#[derive(Debug)]
struct Picked<'a> {
    part: usize,
    docid: u32,
    row: Cow<'a, [u8]>,
}

/// Where a snapshot holds a document or, by its docid, a passage of it.
/// They order by the document's key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Spot {
    key: Vec<u8>,
    part: usize,
    docid: u32,
}

impl Snapshot {
    pub(super) const fn watermark(&self) -> Version {
        self.watermark
    }

    /// How many passages are live.
    pub(super) fn len(&self) -> usize {
        self.parts.iter().map(|held| held.fill().live()).sum()
    }

    /// Each of the documents at `keys` it holds, with the hash of its value.
    pub(super) fn values_at<'k>(
        &self,
        keys: &BTreeSet<&'k [u8]>,
    ) -> Result<BTreeMap<&'k [u8], Hash>, IndexError> {
        let mut values = BTreeMap::new();
        for held in &self.parts {
            values.extend(held.values_at(keys)?);
        }
        Ok(values)
    }

    /// The passages of the documents at `keys` it holds, as they were cut.
    pub(super) fn cut_at(&self, keys: &BTreeSet<&[u8]>) -> Result<Cut, IndexError> {
        let mut passages = Vec::new();
        for held in &self.parts {
            passages.extend(held.cut_at(keys)?);
        }
        Ok(passages.into_iter().collect())
    }

    /// The keys of some documents to embed next, of no more than `most`
    /// passages that are not embedded: the newest first. None is left when
    /// it is empty.
    pub(super) fn unembedded(&self, most: usize) -> Result<BTreeSet<Vec<u8>>, CorruptSegment> {
        for held in self.parts.iter().rev() {
            let keys = held.unembedded(most)?;
            if !keys.is_empty() {
                return Ok(keys);
            }
        }
        Ok(BTreeSet::new())
    }

    /// This snapshot with the documents of `part`, which are at `keys`, in
    /// place of the same it holds; those that changed since `part` was cut
    /// stay as they are here.
    pub(super) fn embedded(&self, keys: &BTreeSet<&[u8]>, part: Part) -> Result<Self, IndexError> {
        let part = Held::new(part);
        let now = self.values_at(keys)?;
        let (same, changed): (Vec<_>, Vec<_>) = part
            .values_at(keys)?
            .into_iter()
            .partition(|(key, value)| now.get(key) == Some(value));
        let at = |documents: Vec<(_, _)>| documents.into_iter().map(|(key, _)| key).collect();
        let mut next = self.after(self.watermark, &at(same), None)?;
        next.parts.push(part.without(&at(changed))?);
        Ok(next)
    }

    /// The keys of the documents it holds.
    pub(super) fn documents(&self) -> Result<Vec<Vec<u8>>, CorruptSegment> {
        let mut documents = Vec::new();
        for held in &self.parts {
            let held = held.documents()?.into_iter();
            documents.extend(held.map(|(key, _)| key.to_vec()));
        }
        Ok(documents)
    }

    /// The snapshot at `at`: this one without the documents at `changed`,
    /// and with `part`, which holds them as they are now.
    pub(super) fn after(
        &self,
        at: Version,
        changed: &BTreeSet<&[u8]>,
        part: Option<Part>,
    ) -> Result<Self, IndexError> {
        let mut parts = self
            .parts
            .iter()
            .map(|held| held.without(changed))
            .collect::<Result<Vec<_>, _>>()?;
        parts.extend(part.map(Held::new));
        Ok(Self {
            parts,
            watermark: at,
        })
    }

    /// The parts to write as one next, merged; `None` when the snapshot is
    /// tidy.
    ///
    /// A part made of one in a file goes to a file of `folder`.
    pub(super) fn merge(&self, folder: Option<&Folder>) -> Result<Option<Merged>, IndexError> {
        let fills: Vec<Fill> = self.parts.iter().map(Held::fill).collect();
        let Some(places) = pick(&fills) else {
            return Ok(None);
        };
        let inputs: Vec<Held> = places
            .into_iter()
            .filter_map(|place| self.parts.get(place).cloned())
            .collect();
        let folder = folder.filter(|_| inputs.iter().any(Held::is_filed));
        Merged::of(inputs, folder).map(Some)
    }

    /// The parts that are in memory alone, merged into a file of `folder`;
    /// `None` when none is.
    pub(super) fn file(&self, folder: &Folder) -> Result<Option<Merged>, IndexError> {
        let unfiled = self.parts.iter().filter(|held| !held.is_filed());
        let inputs: Vec<Held> = unfiled.cloned().collect();
        if inputs.is_empty() {
            return Ok(None);
        }
        Merged::of(inputs, Some(folder)).map(Some)
    }

    /// Saves in `folder` what of the snapshot is in files.
    pub(super) fn save(&self, folder: &Folder) -> Result<(), IndexError> {
        let listed: Vec<Listed> = self.parts.iter().filter_map(Held::listed).collect();
        folder.save(self.watermark, &listed)
    }

    /// This snapshot with `merged` in place of the parts it was made of.
    pub(super) fn with(&self, merged: Merged) -> Self {
        Self {
            parts: merged.replace(&self.parts),
            watermark: self.watermark,
        }
    }

    /// The documents of this and of `others` together, for a search.
    pub(super) fn joined(&self, others: &[Arc<Self>]) -> Self {
        let others = others.iter().flat_map(|other| &other.parts);
        Self {
            parts: self.parts.iter().chain(others).cloned().collect(),
            watermark: self.watermark,
        }
    }

    /// See [`super::Index::search`].
    pub(super) fn search(
        &self,
        encoder: &Encoder,
        (query, scope): (&str, Scope<'_>),
        k: usize,
    ) -> Result<Vec<Hit>, IndexError> {
        let words = Quoted::of(query);
        let within = holding(&self.parts, words.phrases(), self.within(scope)?)?;
        let sought = self.sought((query, &words), &within)?;
        let mut ranked = self.ranked(encoder, &sought, k)?;
        ranked.truncate(k);
        self.hits(&ranked)
    }

    /// See [`super::Index::search_reranked`].
    pub(super) fn search_reranked(
        &self,
        encoder: &Encoder,
        query: &str,
        k: usize,
        reader: &Reader,
    ) -> Result<Vec<Hit>, IndexError> {
        let words = Quoted::of(query);
        let within = holding(
            &self.parts,
            words.phrases(),
            self.within(Scope::Everything)?,
        )?;
        let sought = self.sought((query, &words), &within)?;
        let ranked = self.ranked(encoder, &sought, k.max(READ))?;
        let mut ranked = self.read(query, ranked, reader)?;
        ranked.truncate(k);
        self.hits(&ranked)
    }

    /// See [`super::Index::find`].
    pub(super) fn find(
        &self,
        encoder: &Encoder,
        query: &Query,
        reader: Option<&Reader>,
    ) -> Result<Found, IndexError> {
        let quoted = Quoted::of(query.text());
        let within = self.within(query.filter().map_or(Scope::Everything, Scope::Matching))?;
        let within = holding(&self.parts, quoted.phrases(), within)?;
        let sought = self.sought((query.text(), &quoted), &within)?;
        let (skip, most) = query.page();
        let wanted = if most == 0 {
            0
        } else {
            skip.saturating_add(most)
        };
        let is_ranked = !query.is_wordless() && query.orders().is_empty();
        let mut kept = if query.is_wordless() {
            let firsts = self.each(&within).map(|(held, among)| held.firsts(among));
            Kept::new(firsts.collect())
        } else {
            self.matching(&sought)?
        };
        // Where no document has a word, all that is ranked is what there is.
        let is_near = !query.is_wordless() && kept.len() == 0;
        let ranked = if is_near || (is_ranked && wanted != 0) {
            self.documents_ranked(encoder, &sought, wanted, reader)?
        } else {
            Vec::new()
        };
        let counted = if is_near { ranked.len() } else { wanted };
        for (spot, _) in ranked.iter().take(counted) {
            kept.insert(self.place_of(spot)?);
        }
        let documents = if is_ranked {
            ranked
        } else {
            let places = self.in_order(kept.clone(), query.orders(), wanted)?;
            self.shown(&places, &sought)?
        };
        let page: Vec<Scored<Spot>> = documents.into_iter().skip(skip).take(most).collect();
        let (fields, values) = query.facets();
        let facets = fields
            .iter()
            .map(|field| self.facet(&kept, field, values))
            .collect::<Result<_, _>>()?;
        let words = match query.telling() {
            Telling::Words => sought.asked.told(&sought.documents)?,
            Telling::Nothing => Words::default(),
        };
        Ok(Found::new(self.hits(&page)?, (kept.len(), facets), words))
    }

    /// The documents of `scope`.
    fn within(&self, scope: Scope<'_>) -> Result<Within, IndexError> {
        self.parts.iter().map(|held| scope.within(held)).collect()
    }

    /// What `query`, which has `words`, looks for in the documents `within`.
    fn sought<'a>(
        &'a self,
        (query, words): (&'a str, &Quoted),
        within: &'a Within,
    ) -> Result<Sought<'a>, IndexError> {
        let documents: Vec<View<'_, Section>> = self
            .each(within)
            .map(|(held, among)| held.documents_among(among))
            .collect();
        let asked = Asked::of(words, &documents)?;
        Ok(Sought {
            query,
            within,
            documents,
            asked,
        })
    }

    /// The documents that have [as many](FOURTHS) of the words `sought` as
    /// any has.
    fn matching(&self, sought: &Sought<'_>) -> Result<Kept, IndexError> {
        let counts = sought
            .documents
            .iter()
            .map(|documents| words_in(documents, &sought.asked))
            .collect::<Result<Vec<_>, _>>()?;
        let best = counts.iter().flatten().max().copied().unwrap_or(0);
        let enough = best.saturating_mul(FOURTHS).div_ceil(4).max(1);
        let parts = self.parts.iter().zip(&counts).map(|(held, counts)| {
            let having = (0..).zip(counts).filter(|&(_, &has)| has >= enough);
            held.firsts_of(having.map(|(docid, _)| docid))
        });
        Ok(Kept::new(parts.collect()))
    }

    /// The best documents by how well they match, each once and by its best
    /// passage: `wanted` at least, if there are so many. `reader` reads the
    /// best passages, if there is one.
    fn documents_ranked(
        &self,
        encoder: &Encoder,
        sought: &Sought<'_>,
        wanted: usize,
        reader: Option<&Reader>,
    ) -> Result<Vec<Scored<Spot>>, IndexError> {
        let mut ranked = Vec::new();
        for most in std::iter::successors(Some(RANKED), |most| most.checked_mul(2)) {
            ranked = self.ranked(encoder, sought, most)?;
            let documents: BTreeSet<&[u8]> = ranked.iter().map(|(spot, _)| &*spot.key).collect();
            // Not as many as there might be are all there are.
            if documents.len() >= wanted || ranked.len() != most {
                break;
            }
        }
        let mut documents = match reader {
            Some(reader) => self.read(sought.query, ranked, reader)?,
            None => ranked,
        };
        let mut seen = BTreeSet::new();
        documents.retain(|(spot, _)| seen.insert(spot.key.clone()));
        Ok(documents)
    }

    /// The first `wanted` documents of `left` in the order of `orders`, and
    /// then of their keys.
    fn in_order(
        &self,
        mut left: Kept,
        orders: &[Order],
        wanted: usize,
    ) -> Result<Vec<Place>, IndexError> {
        let Some((order, then)) = orders.split_first() else {
            let mut first = Vec::new();
            for (part, docid) in left.first(wanted) {
                let held = self.parts.get(part).ok_or(DecodeError::Invalid)?;
                first.push((held.key_of(docid)?, (part, docid)));
            }
            first.sort_unstable();
            first.truncate(wanted);
            return Ok(first.into_iter().map(|(_, place)| place).collect());
        };
        let mut places = Vec::new();
        if let Some(field) = Field::new(order.field()) {
            let (among, span) = (left.clone(), field.compared());
            let mut terms = self.walk(&among, &span, order.way());
            while left.len() != 0
                && let Some(more) = wanted.checked_sub(places.len()).filter(|&more| more != 0)
                && let Some(shared) = terms.advance()?
            {
                // One of several values came by its first.
                let mut same = shared.places().to_vec();
                same.retain(|&place| left.take(place));
                places.extend(match same.as_slice() {
                    [] | [_] => same,
                    several => self.in_order(left.only(several), then, more)?,
                });
            }
        }
        if left.len() != 0 {
            let more = wanted.saturating_sub(places.len());
            places.extend(self.in_order(left, then, more)?);
        }
        Ok(places)
    }

    /// The terms in `span` of the facts of `kept`, the way `way` goes.
    fn walk<'a>(&'a self, kept: &'a Kept, span: &'a TermSpan, way: Way) -> Walk<'a> {
        Held::walk(self.parts.iter().zip(kept.parts()), span, way)
    }

    /// The documents at `places` by the passage of each that has most of what
    /// is `sought`.
    fn shown(
        &self,
        places: &[Place],
        sought: &Sought<'_>,
    ) -> Result<Vec<Scored<Spot>>, IndexError> {
        let mut documents = Vec::with_capacity(places.len());
        for &(part, docid) in places {
            let held = self.parts.get(part).ok_or(DecodeError::Invalid)?;
            let (docid, key) = held.document_of(docid)?;
            documents.push((Spot { key, part, docid }, 0.0));
        }
        Ok(self.passages(&documents, (&sought.asked, sought.within), &[])?)
    }

    /// How many documents of `kept` have each value of `field`, the `most`
    /// commonest.
    fn facet(&self, kept: &Kept, field: &str, most: usize) -> Result<Facet, IndexError> {
        let name = field.to_owned();
        let Some(field) = Field::new(field) else {
            return Ok(Facet::new(name, (Vec::new(), 0), None));
        };
        let span = field.compared();
        let counted = Counted::of(self.walk(kept, &span, Way::Up), (&field, most))?;
        let (numbers, distinct) = (counted.numbers(&field), counted.distinct());
        let values = (counted.into_values(&field), distinct);
        Ok(Facet::new(name, values, numbers))
    }

    /// Where the document of the passage at `spot` is.
    fn place_of(&self, spot: &Spot) -> Result<Place, IndexError> {
        let first = self.part_of(spot)?.beside(spot.docid).start;
        Ok((spot.part, first))
    }

    /// `ranked` as `reader` ranks the best of them, having read them.
    fn read(
        &self,
        query: &str,
        mut read: Vec<Scored<Spot>>,
        reader: &Reader,
    ) -> Result<Vec<Scored<Spot>>, IndexError> {
        let unread = read.split_off(read.len().min(READ));
        // Passages of one document with the same around them are read once.
        let mut texts = BTreeMap::new();
        let mut around = Vec::with_capacity(read.len());
        for (spot, _) in &read {
            let (docids, text) = self.around(spot)?;
            let place = (spot.part, docids);
            let _same = texts.insert(place.clone(), text);
            around.push(place);
        }
        let (places, texts): (Vec<_>, Vec<_>) = texts.into_iter().unzip();
        let scores: BTreeMap<_, _> = places.iter().zip(reader.read(query, &texts)?).collect();
        let scores: Vec<Option<f32>> = around
            .iter()
            .map(|place| scores.get(place).copied())
            .collect();
        Ok(fuse::read(read, &scores, unread))
    }

    /// The best passages by all but reading them: `k`, or some more that are
    /// ranked anyway.
    fn ranked(
        &self,
        encoder: &Encoder,
        sought: &Sought<'_>,
        k: usize,
    ) -> Result<Vec<Scored<Spot>>, IndexError> {
        let wanted = CANDIDATES.max(k);
        let asked = &sought.asked;
        let lexical = lexical(&sought.documents, asked, wanted)?;
        if let Some(probe) = encoder.query(sought.query)? {
            let picked = self.picked((probe.embedding(), Measure::Dot), sought.within, wanted)?;
            let fused = |at: &[f32], most| {
                let nearest = self.nearest(&picked, (at, Measure::Dot), wanted)?;
                let lexical = self.passages(&lexical, (asked, sought.within), &nearest)?;
                let near = self.beside(nearest, &lexical, at)?;
                Ok::<_, IndexError>(oleaph_fuse::fused(&lexical, &near, Fusion::default(), most))
            };
            let like = self.rows(&fused(probe.embedding(), LIKE)?)?;
            let moved = toward(probe.embedding(), &like);
            self.reranked(fused(&moved, wanted)?, encoder, &probe)
        } else {
            let best = oleaph_fuse::alone(&lexical);
            Ok(self.passages(&best, (asked, sought.within), &[])?)
        }
    }

    /// The passage at `spot` with what stands around it in its document, as
    /// a [`Reader`] reads it: the document's first passage, which tells what
    /// it is, those that follow this one, then those before it, until they
    /// are [`READ_CHARS`] long; and which passages they are.
    fn around(&self, spot: &Spot) -> Result<(BTreeSet<u32>, String), IndexError> {
        let held = self.part_of(spot)?;
        let all = held.beside(spot.docid);
        let nearest = [spot.docid, all.start]
            .into_iter()
            .chain(spot.docid..all.end)
            .chain((all.start..spot.docid).rev());
        let mut texts = BTreeMap::new();
        let mut chars = 0_usize;
        for docid in nearest {
            if chars >= READ_CHARS {
                break;
            }
            if let btree_map::Entry::Vacant(vacant) = texts.entry(docid) {
                let text = vacant.insert(held.passage(docid).record()?.text().to_owned());
                chars = chars.saturating_add(text.chars().count());
            }
        }
        let (docids, texts): (_, Vec<String>) = texts.into_iter().unzip();
        Ok((docids, texts.join("\n")))
    }

    /// `nearest`, and those of `passages` that are embedded but not among
    /// them, each with the dot product of its embedding and `query`.
    fn beside(
        &self,
        mut nearest: Vec<Scored<Spot>>,
        passages: &[Scored<Spot>],
        query: &[f32],
    ) -> Result<Vec<Scored<Spot>>, IndexError> {
        let held: BTreeSet<Spot> = nearest.iter().map(|(spot, _)| spot.clone()).collect();
        for (spot, _) in passages.iter().filter(|(spot, _)| !held.contains(spot)) {
            let vector = self.part_of(spot)?.passage(spot.docid).vector()?;
            if let Some(vector) = vector {
                let score = Measure::Dot.of(&vector, query);
                nearest.push((spot.clone(), f64::from(score)));
            }
        }
        Ok(nearest)
    }

    /// `fused` as late interaction with `probe` ranks them.
    fn reranked(
        &self,
        fused: Vec<Scored<Spot>>,
        encoder: &Encoder,
        probe: &Probe,
    ) -> Result<Vec<Scored<Spot>>, IndexError> {
        let late = fused
            .iter()
            .map(|(spot, _)| {
                Ok(encoder
                    .rerank(probe, self.record(spot)?.late())?
                    .map(f64::from))
            })
            .collect::<Result<Vec<_>, IndexError>>()?;
        Ok(oleaph_fuse::reranked(fused, &late, Share::OF_LATE))
    }

    /// The passages that `documents`, ranked by words, are to be found by,
    /// each with its document's score: those of it among `nearest`, or else
    /// the one that has most of what was `asked`.
    fn passages(
        &self,
        documents: &[Scored<Spot>],
        (asked, within): (&Asked, &Within),
        nearest: &[Scored<Spot>],
    ) -> Result<Vec<Scored<Spot>>, CorruptSegment> {
        let mut near: BTreeMap<&[u8], Vec<u32>> = BTreeMap::new();
        for (spot, _) in nearest {
            near.entry(&spot.key).or_default().push(spot.docid);
        }
        let run = |spot: &Spot| {
            let held = self.parts.get(spot.part);
            held.map_or(0..0, |held| held.passages_of(spot.docid))
        };
        // One with a passage alone has no other to be found by.
        let choice = |spot: &Spot| {
            let run = run(spot);
            match (near.contains_key(&*spot.key), run.len()) {
                (false, 2..) => Some(Run::new(spot.part, run)),
                _ => None,
            }
        };
        let runs: Vec<Run> = documents
            .iter()
            .filter_map(|(spot, _)| choice(spot))
            .collect();
        let views: Vec<View<'_, Section>> = self
            .each(within)
            .map(|(held, among)| held.words_among(among))
            .collect();
        let params = Bm25Params::default();
        let mut best = best_in_runs(&views, STEMS, &asked.terms(), params, &runs)?.into_iter();
        let mut passages = Vec::with_capacity(documents.len());
        for (spot, score) in documents {
            let best = choice(spot).and_then(|_| best.next()).flatten();
            let docids = near.get(&*spot.key).cloned();
            let docids = docids.unwrap_or_else(|| vec![best.unwrap_or_else(|| run(spot).start)]);
            passages.extend(docids.into_iter().map(|docid| {
                let key = spot.key.clone();
                (
                    Spot {
                        key,
                        docid,
                        ..*spot
                    },
                    *score,
                )
            }));
        }
        Ok(passages)
    }

    /// The passages `within` those of each part whose codes lie nearest
    /// `query` by `measure`, [so many](PICKED) for each `wanted`.
    fn picked(
        &self,
        (query, measure): (&[f32], Measure),
        within: &Within,
        wanted: usize,
    ) -> Result<Vec<Picked<'_>>, IndexError> {
        let coded = U4Query::new(query);
        let most = wanted.saturating_mul(PICKED);
        let mut all = Vec::new();
        for (place, (held, among)) in self.each(within).enumerate() {
            let near = scored(held.codes_among(among), &coded).into_iter();
            let near = near.map(|(dot, (docid, square))| (measure.about(dot, square), docid));
            let near = first(near.collect(), most).into_iter();
            all.extend(near.map(|(score, docid)| (score, (place, docid))));
        }
        let mut picked = Vec::new();
        for (_, (part, docid)) in self.first(all, most)? {
            let held = self.parts.get(part);
            let row = held.map(|held| held.passage(docid).vector()).transpose()?;
            picked.extend(row.flatten().map(|row| Picked { part, docid, row }));
        }
        Ok(picked)
    }

    /// The `wanted` of `near`, each in a part and there at a docid, that score
    /// highest. Of those that score alike, the ones whose keys come first,
    /// wherever each is.
    fn first(
        &self,
        near: Vec<(f32, Place)>,
        wanted: usize,
    ) -> Result<Vec<(f32, Place)>, IndexError> {
        let mut near = first(near, usize::MAX);
        let last = wanted.checked_sub(1).and_then(|last| near.get(last));
        let Some(&(last, _)) = last else {
            near.truncate(wanted);
            return Ok(near);
        };
        let above = near.partition_point(|(score, _)| score.total_cmp(&last).is_gt());
        let mut alike = Vec::new();
        for (score, (part, docid)) in near.split_off(above) {
            if score.total_cmp(&last).is_ne() {
                break;
            }
            if let Some(held) = self.parts.get(part) {
                alike.push((held.key_of(docid)?, (score, (part, docid))));
            }
        }
        alike.sort_by(|(one, (_, here)), (other, (_, there))| {
            one.cmp(other).then_with(|| here.cmp(there))
        });
        near.extend(alike.into_iter().map(|(_, one)| one));
        near.truncate(wanted);
        Ok(near)
    }

    /// The `wanted` of `picked` whose embeddings lie nearest `query` by
    /// `measure`, nearest first.
    fn nearest(
        &self,
        picked: &[Picked<'_>],
        (query, measure): (&[f32], Measure),
        wanted: usize,
    ) -> Result<Vec<Scored<Spot>>, IndexError> {
        let near = picked.iter().map(|picked| {
            let score = measure.of(&picked.row, query);
            (score, (picked.part, picked.docid))
        });
        let near = first(near.collect(), wanted);
        let mut spots = Vec::with_capacity(near.len());
        for (score, (part, docid)) in near {
            if let Some(held) = self.parts.get(part) {
                let key = held.key_of(docid)?;
                spots.push((Spot { key, part, docid }, f64::from(score)));
            }
        }
        Ok(spots)
    }

    /// The embeddings of those of `passages` that are embedded.
    fn rows(&self, passages: &[Scored<Spot>]) -> Result<Vec<Cow<'_, [u8]>>, IndexError> {
        let mut rows = Vec::with_capacity(passages.len());
        for (spot, _) in passages {
            rows.extend(self.part_of(spot)?.passage(spot.docid).vector()?);
        }
        Ok(rows)
    }

    /// Each part, with the documents of it to look among.
    fn each<'a>(
        &'a self,
        within: &'a Within,
    ) -> impl Iterator<Item = (&'a Held, Option<&'a Among>)> {
        self.parts
            .iter()
            .zip(within)
            .map(|(held, among)| (held, among.as_ref()))
    }

    /// The part that the passage at `spot` is in.
    fn part_of(&self, spot: &Spot) -> Result<&Held, IndexError> {
        let held = self.parts.get(spot.part);
        Ok(held.ok_or(DecodeError::Invalid)?)
    }

    fn record(&self, spot: &Spot) -> Result<Record, IndexError> {
        self.part_of(spot)?.passage(spot.docid).record()
    }

    fn hits(&self, ranked: &[Scored<Spot>]) -> Result<Vec<Hit>, IndexError> {
        ranked
            .iter()
            .map(|(spot, score)| self.hit(spot, *score))
            .collect()
    }

    fn hit(&self, spot: &Spot, score: f64) -> Result<Hit, IndexError> {
        let (_, first) = self.place_of(spot)?;
        let number = u16::try_from(spot.docid.saturating_sub(first)).unwrap_or(u16::MAX);
        let text = self.record(spot)?.text().to_owned();
        Ok(Hit::new(
            spot.key.clone(),
            (number, text),
            fuse::fixed(score),
        ))
    }
}

/// The docids of those of `documents` that have any of `stems`.
fn having_any<'s>(
    documents: &View<'_, Section>,
    stems: impl Iterator<Item = &'s [u8]>,
) -> Result<Docids, CorruptSegment> {
    let segment = documents.segment();
    let mut having = Docids::none(segment.doc_count());
    for stem in stems {
        let postings = segment.term(STEMS, stem)?;
        let postings = postings.map(|postings| postings.postings()).transpose()?;
        for posting in postings.into_iter().flatten() {
            if !documents.is_deleted(posting.docid()) {
                having.insert(posting.docid());
            }
        }
    }
    Ok(having)
}

/// How many of the words `asked` each of `documents` has, by docid.
fn words_in(documents: &View<'_, Section>, asked: &Asked) -> Result<Vec<u16>, CorruptSegment> {
    let segment = documents.segment();
    let mut counts = vec![0_u16; usize::try_from(segment.doc_count()).unwrap_or(0)];
    for stems in asked.words() {
        let having = having_any(documents, stems)?;
        for docid in having.iter() {
            let count = usize::try_from(docid)
                .ok()
                .and_then(|at| counts.get_mut(at));
            if let Some(count) = count {
                *count = count.saturating_add(1);
            }
        }
    }
    Ok(counts)
}

/// The `wanted` of `documents` that BM25 ranks highest for what was `asked`
/// of their titles and their whole texts, best first.
///
/// On 50,000 articles' paragraphs of MIRACL in English this gives nDCG@10
/// of 0.48; ranking each by the best of its passages gave 0.34.
fn lexical(
    documents: &[View<'_, Section>],
    asked: &Asked,
    wanted: usize,
) -> Result<Vec<Scored<Spot>>, CorruptSegment> {
    let fields = [STEMS, TITLE].map(FieldPart::new);
    let params = Bm25Params::default();
    let found = search_fields(documents, &fields, &asked.terms(), params, wanted)?;
    Ok(found
        .into_iter()
        .map(|found| {
            let spot = Spot {
                key: found.key().to_vec(),
                part: found.view(),
                docid: found.docid(),
            };
            (spot, f64::from(found.score()))
        })
        .collect())
}

/// The `wanted` of `near` that score highest, the highest first.
fn first<T: Ord>(mut near: Vec<(f32, T)>, wanted: usize) -> Vec<(f32, T)> {
    let farther = |a: &(f32, T), b: &(f32, T)| -> Ordering {
        b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1))
    };
    if wanted < near.len() {
        let _nth = near.select_nth_unstable_by(wanted, farther);
        near.truncate(wanted);
    }
    near.sort_unstable_by(farther);
    near
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use oleaph_storage::Version;

    use super::phrased::having_stems;
    use super::{LIKE, Quoted, Scope, Snapshot, first};
    use crate::Measure;
    use crate::facts::Facts;
    use crate::index::Hit;
    use crate::index::dense::tests::tiny;
    use crate::index::dense::{Dense, Encoder};
    use crate::index::part::{Cut, Part};

    /// `snapshot` at `at`, with each of `documents` as the passages given
    /// (none: deleted).
    fn after(snapshot: &Snapshot, at: u64, documents: &[(&str, &[&str])]) -> Snapshot {
        let changed: BTreeSet<&[u8]> = documents.iter().map(|(key, _)| key.as_bytes()).collect();
        let mut cut = Cut::default();
        for (key, passages) in documents {
            let passages = passages.iter().map(|&text| text.to_owned()).collect();
            let value = (blake3::hash(b"value"), Facts::default());
            cut.add(key.as_bytes(), &value, (String::new(), passages));
        }
        let part = Part::of(cut).unwrap();
        snapshot.after(Version::new(at), &changed, part).unwrap()
    }

    fn found(snapshot: &Snapshot, query: &str) -> Vec<String> {
        let mut found: Vec<String> = snapshot
            .search(&Encoder::Lexical, (query, Scope::Everything), 100)
            .unwrap()
            .iter()
            .map(|hit| {
                let key = String::from_utf8_lossy(hit.key()).into_owned();
                format!("{key}#{} {}", hit.passage(), hit.text())
            })
            .collect();
        found.sort();
        found
    }

    /// Eight documents of two passages each, a part apiece.
    fn eight() -> Snapshot {
        (1..=8).fold(Snapshot::default(), |snapshot, n| {
            after(
                &snapshot,
                n,
                &[(&format!("doc{n}"), &["old one", "old two"])],
            )
        })
    }

    #[test]
    fn what_changes_during_a_merge_holds_after_it() {
        let before = eight();
        let merged = before.merge(None).unwrap().expect("a full tier");
        let changed = after(&before, 9, &[("doc3", &["new"]), ("doc5", &[])]);
        let tidied = changed.with(merged);
        assert_eq!(tidied.parts.len(), 2, "the merged part and the new one");
        assert_eq!(tidied.watermark(), Version::new(9));
        assert_eq!(tidied.len(), 13, "six documents of two, and one of one");
        assert_eq!(found(&tidied, "new"), ["doc3#0 new"]);
        for (query, passage) in [("one", "#0 old one"), ("two", "#1 old two")] {
            let old = [1, 2, 4, 6, 7, 8].map(|n| format!("doc{n}{passage}"));
            assert_eq!(found(&tidied, query), old, "each with its own text");
        }
        assert!(tidied.merge(None).unwrap().is_none(), "tidy");
    }

    #[test]
    fn only_documents_with_all_words_of_a_phrase_are_looked_at() {
        let texts: [(&str, &[&str]); 4] = [
            ("both", &["green tea"]),
            ("first", &["green"]),
            ("second", &["tea"]),
            ("turned", &["tea is green"]),
        ];
        let snapshot = after(&Snapshot::default(), 1, &texts);
        let quoted = Quoted::of("\"green tea\"");
        let [held] = snapshot.parts.as_slice() else {
            panic!("one part");
        };
        let maybe = having_stems(&held.documents_among(None), quoted.phrases()).unwrap();
        assert_eq!(maybe.len(), 2, "both, and turned");
    }

    #[test]
    fn the_nearest_come_first_and_no_more_than_wanted() {
        let near = vec![(0.5, 8), (0.9, 4), (0.5, 7), (-1.0, 1)];
        let order = [(0.9, 4), (0.5, 7), (0.5, 8), (-1.0, 1)];
        for wanted in 0..=5 {
            let expected: Vec<(f32, i32)> = order.iter().copied().take(wanted).collect();
            assert_eq!(first(near.clone(), wanted), expected, "{wanted}");
        }
    }

    #[test]
    fn the_nearest_are_ranked_by_their_whole_embeddings() {
        // Half of them so close to each other that their codes are the same.
        let row = |n: u16| {
            let (n, tiny) = (f32::from(n), f32::from(n % 32) / 1e6);
            let apart = if n < 32.0 { 0.0 } else { n / 128.0 };
            [1.0 - apart, 0.5 + tiny, 0.25, -0.5]
        };
        let query = [1.0, 1.0, 0.0, 0.0];
        let near = (&query[..], Measure::Dot);
        let exact = |[a, b, _, _]: [f32; 4]| a + b;
        let mut cut = Cut::default();
        let mut made = BTreeMap::new();
        for n in 0..64_u16 {
            let value = (blake3::hash(b"value"), Facts::default());
            cut.add(
                &n.to_be_bytes(),
                &value,
                (String::new(), vec![n.to_string()]),
            );
            let bytes = row(n).iter().flat_map(|v| v.to_le_bytes()).collect();
            let _none = made.insert(n.to_string(), Dense::new(bytes, None));
        }
        cut.embed(&made);
        let part = Part::of(cut).unwrap();
        let snapshot = Snapshot::default()
            .after(Version::new(1), &BTreeSet::new(), part)
            .unwrap();
        let picked = snapshot.picked(near, &vec![None], 16).unwrap();
        let found: Vec<(u32, f64)> = snapshot
            .nearest(&picked, near, 16)
            .unwrap()
            .into_iter()
            .map(|(spot, score)| (spot.docid, score))
            .collect();
        let expected: Vec<(u32, f64)> = (16..32)
            .rev()
            .map(|n| (u32::from(n), f64::from(exact(row(n)))))
            .collect();
        assert_eq!(found, expected);

        let nearest = |wanted| snapshot.nearest(&picked, near, wanted).unwrap();
        let mut beside = snapshot.beside(nearest(16), &nearest(64), &query).unwrap();
        beside.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        assert_eq!(beside, nearest(64), "each once, as near as it is");

        let rows = snapshot.rows(&nearest(2)).unwrap();
        let bytes = [31, 30].map(|n| row(n).map(f32::to_le_bytes).concat());
        assert_eq!(rows, bytes, "their embeddings, in order");
        let words = after(&Snapshot::default(), 1, &[("a", &["x"])]);
        let spot = |key: &[u8]| {
            let spot = super::Spot {
                key: key.to_vec(),
                part: 0,
                docid: 0,
            };
            [(spot, 1.0)]
        };
        assert!(words.rows(&spot(b"a")).unwrap().is_empty(), "not embedded");
    }

    #[test]
    fn what_is_like_the_best_is_found_before_what_is_not() {
        let encoder = Encoder::Embedded(tiny().unwrap());
        let probe = encoder.query("tea").unwrap().unwrap();
        let along = probe.embedding();
        // Across the query: its values swapped by pairs, one of each negated.
        let across = along.as_chunks::<2>().0.iter().flat_map(|[a, b]| [*b, -a]);
        let across: Vec<f32> = across.collect();
        assert_eq!(along.len(), across.len());
        let mut cut = Cut::default();
        let mut made = BTreeMap::new();
        let best = (0..LIKE).map(|n| (format!("best {n}"), 0.9, 0.4));
        let others = [
            ("like".to_owned(), 0.5, 0.8),
            ("unlike".to_owned(), 0.6, -0.8),
        ];
        for (name, a, b) in best.chain(others) {
            let value = (blake3::hash(b"value"), Facts::default());
            cut.add(name.as_bytes(), &value, (String::new(), vec![name.clone()]));
            let row = along.iter().zip(&across).map(|(x, y)| a * x + b * y);
            let row = row.flat_map(f32::to_le_bytes).collect();
            let _none = made.insert(name, Dense::new(row, None));
        }
        cut.embed(&made);
        let part = Part::of(cut).unwrap();
        let snapshot = Snapshot::default()
            .after(Version::new(1), &BTreeSet::new(), part)
            .unwrap();
        let hits = snapshot
            .search(&encoder, ("tea", Scope::Everything), 10)
            .unwrap();
        let texts: Vec<&str> = hits.iter().skip(LIKE).map(Hit::text).collect();
        assert_eq!(texts, ["like", "unlike"], "though farther from the query");
    }

    #[test]
    fn a_part_with_nothing_left_is_dropped() {
        let snapshot = after(&Snapshot::default(), 1, &[("a", &["x"]), ("b", &["y"])]);
        let emptied = after(&snapshot, 2, &[("a", &[]), ("b", &[])]);
        assert_eq!((emptied.parts.len(), emptied.len()), (1, 0));
        let merged = emptied.merge(None).unwrap().expect("a hollow part");
        assert!(emptied.with(merged).parts.is_empty(), "nothing is left");
    }

    #[test]
    fn a_document_whose_key_starts_another_is_deleted_alone() {
        // `a`'s second passage sorts after the first of `a\0\0`.
        let documents: [(&str, &[&str]); 3] = [
            ("a", &["x", "x"]),
            ("a\0\0", &["x", "x"]),
            ("a\0\0\0", &["x"]),
        ];
        let snapshot = after(&Snapshot::default(), 1, &documents);
        let left = after(&snapshot, 2, &[("a", &[])]);
        assert_eq!(found(&left, "x"), ["a\0\0\0#0 x", "a\0\0#0 x"]);
        assert_eq!(left.len(), 3);
        let one = after(&snapshot, 2, &[("a", &[]), ("a\0\0\0", &[])]);
        assert_eq!(found(&one, "x"), ["a\0\0#0 x"]);
        assert_eq!(one.len(), 2);
    }

    #[test]
    fn a_passage_is_read_with_what_stands_around_it() {
        let long = ["a", "b", "c", "d", "e", "f", "g"].map(|letter| letter.repeat(250));
        let long: Vec<&str> = long.iter().map(String::as_str).collect();
        let documents: [(&str, &[&str]); 2] = [("long", &long), ("short", &["hh", "ii"])];
        let snapshot = after(&Snapshot::default(), 1, &documents);
        let read = |word: &str| {
            let query = format!("{word} ");
            let within = snapshot.within(Scope::Everything).unwrap();
            let sought = snapshot
                .sought((&query, &Quoted::of(&query)), &within)
                .unwrap();
            let ranked = snapshot.ranked(&Encoder::Lexical, &sought, 1).unwrap();
            let [(spot, _)] = &ranked[..] else {
                panic!("one is found: {ranked:?}");
            };
            let (docids, text) = snapshot.around(spot).unwrap();
            let letters: String = text
                .lines()
                .filter_map(|line| line.chars().next())
                .collect();
            assert_eq!(docids.len(), letters.len(), "each passage a line");
            letters
        };
        assert_eq!(read(long[3]), "ade", "the first, it and the next");
        assert_eq!(read(long[0]), "abc", "the first is it");
        assert_eq!(read(long[6]), "afg", "the last, with the one before");
        assert_eq!(read("hh"), "hi", "all of a short one");
    }
}
