//! The index as of one version: what a search reads, whatever is written
//! meanwhile.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use blake3::Hash;
use concorde_rank::Bm25Params;
use concorde_segment::{CorruptSegment, View, search};
use oleaph_storage::Version;
use sextant_index::{F32Row, U4Query};

use super::dense::Encoder;
use super::docids::Docids;
use super::folder::{Folder, Listed, Saved};
use super::fuse::{self, Scored};
use super::held::{Held, Merged};
use super::key;
use super::part::{Cut, Part, Record, TEXT};
use super::stored::Section;
use super::tiers::{Fill, pick};
use super::{Hit, IndexError};
use crate::analyze::terms;
use crate::filter::Filter;

/// The passages a search looks at in each ranking before fusing them, at
/// least.
const CANDIDATES: usize = 50;

/// How many passages, for each wanted, the codes of the embeddings pick for
/// the embeddings to rank: as many hold all those wanted, as
/// [`part`](super::part) measured.
const PICKED: usize = 2;

/// The passages of each part a search looks among: `None` for all that are
/// live.
type Among = Vec<Option<Docids>>;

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

/// Where a snapshot holds a passage. Passages order by key.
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
            documents.extend(held.documents()?);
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

    /// See [`super::Index::search`].
    pub(super) fn search(
        &self,
        encoder: &Encoder,
        (query, filter): (&str, Option<&Filter>),
        k: usize,
    ) -> Result<Vec<Hit>, IndexError> {
        let among = self
            .parts
            .iter()
            .map(|held| filter.map(|filter| held.matching(filter)).transpose())
            .collect::<Result<Among, _>>()?;
        let wanted = CANDIDATES.max(k);
        let lexical = self.lexical(query, &among, wanted)?;
        let probe = encoder.query(query)?;
        let nearest = probe
            .as_ref()
            .map(|probe| self.nearest(probe.embedding(), &among, wanted))
            .transpose()?;
        let fused = fuse::hybrid(&lexical, nearest.as_deref(), wanted);
        let mut ranked = match &probe {
            Some(probe) => {
                let late = fused
                    .iter()
                    .map(|(spot, _)| {
                        let record = self.record(spot)?;
                        let late = record.as_ref().and_then(Record::late);
                        Ok(encoder.rerank(probe, late)?)
                    })
                    .collect::<Result<Vec<_>, IndexError>>()?;
                fuse::rerank(fused, &late)
            }
            None => fused,
        };
        ranked.truncate(k);
        let mut hits = Vec::with_capacity(ranked.len());
        for (spot, score) in ranked {
            let record = self.record(&spot)?;
            hits.extend(
                key::split(&spot.key)
                    .zip(record)
                    .map(|((document, passage), record)| Hit {
                        key: document.to_vec(),
                        passage,
                        text: record.text().to_owned(),
                        score: fuse::fixed(score),
                    }),
            );
        }
        Ok(hits)
    }

    /// The `wanted` passages `among` those of each part that BM25 ranks
    /// highest for the words of `query`, best first.
    fn lexical(
        &self,
        query: &str,
        among: &Among,
        wanted: usize,
    ) -> Result<Vec<Scored<Spot>>, CorruptSegment> {
        let terms = terms(query);
        let terms: Vec<&[u8]> = terms.iter().map(String::as_bytes).collect();
        let views: Vec<View<'_, Section>> = self
            .each(among)
            .map(|(held, among)| held.words_among(among))
            .collect();
        let found = search(&views, TEXT, &terms, Bm25Params::default(), wanted)?;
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

    /// The `wanted` passages `among` those of each part whose embeddings lie
    /// nearest `query` by dot product, nearest first.
    fn nearest(
        &self,
        query: &[f32],
        among: &Among,
        wanted: usize,
    ) -> Result<Vec<Scored<Spot>>, IndexError> {
        let coded = U4Query::new(query);
        let all = self
            .each(among)
            .enumerate()
            .flat_map(|(place, (held, among))| {
                let coded = &coded;
                held.codes_among(among)
                    .map(move |(docid, code)| (code.dot(coded), place, docid))
            })
            .collect();
        let mut near = Vec::new();
        for (_, place, docid) in first(all, wanted.saturating_mul(PICKED)) {
            let held = self.parts.get(place);
            let vector = held.map(|held| held.passage(docid).vector()).transpose()?;
            if let Some(vector) = vector.flatten() {
                near.push((F32Row::new(&vector).dot(query), place, docid));
            }
        }
        let near = first(near, wanted);
        let mut spots = Vec::with_capacity(near.len());
        for (score, place, docid) in near {
            let Some(held) = self.parts.get(place) else {
                continue;
            };
            for key in held.keys_of(&[docid])? {
                let spot = Spot {
                    key: key.to_vec(),
                    part: place,
                    docid,
                };
                spots.push((spot, f64::from(score)));
            }
        }
        Ok(spots)
    }

    /// Each part, with the passages of it to look among.
    fn each<'a>(
        &'a self,
        among: &'a Among,
    ) -> impl Iterator<Item = (&'a Held, Option<&'a Docids>)> {
        self.parts
            .iter()
            .zip(among)
            .map(|(held, among)| (held, among.as_ref()))
    }

    fn record(&self, spot: &Spot) -> Result<Option<Record>, IndexError> {
        self.parts
            .get(spot.part)
            .map(|held| held.passage(spot.docid).record())
            .transpose()
    }
}

/// A passage's score, its part's place and its docid there.
type Near = (f32, usize, u32);

/// The `wanted` of `near` that score highest, the highest first.
fn first(mut near: Vec<Near>, wanted: usize) -> Vec<Near> {
    let farther = |a: &Near, b: &Near| -> Ordering {
        b.0.total_cmp(&a.0)
            .then_with(|| (a.1, a.2).cmp(&(b.1, b.2)))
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

    use super::{Near, Snapshot, first};
    use crate::facts::Facts;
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
            cut.add(key.as_bytes(), value, passages).unwrap();
        }
        let part = Part::of(cut).unwrap();
        snapshot.after(Version::new(at), &changed, part).unwrap()
    }

    fn found(snapshot: &Snapshot, query: &str) -> Vec<String> {
        let mut found: Vec<String> = snapshot
            .search(&Encoder::Lexical, (query, None), 100)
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
        let old: Vec<String> = [1, 2, 4, 6, 7, 8]
            .iter()
            .flat_map(|n| [format!("doc{n}#0 old one"), format!("doc{n}#1 old two")])
            .collect();
        assert_eq!(found(&tidied, "old"), old, "each with its own text");
        assert!(tidied.merge(None).unwrap().is_none(), "tidy");
    }

    #[test]
    fn the_nearest_come_first_and_no_more_than_wanted() {
        let near = vec![(0.5, 1, 0), (0.9, 0, 4), (0.5, 0, 7), (-1.0, 0, 1)];
        let order = [(0.9, 0, 4), (0.5, 0, 7), (0.5, 1, 0), (-1.0, 0, 1)];
        for wanted in 0..=5 {
            let expected: Vec<Near> = order.iter().copied().take(wanted).collect();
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
        let exact = |[a, b, _, _]: [f32; 4]| a + b;
        let mut cut = Cut::default();
        let mut made = BTreeMap::new();
        for n in 0..64_u16 {
            let value = (blake3::hash(b"value"), Facts::default());
            cut.add(&n.to_be_bytes(), value, vec![n.to_string()])
                .unwrap();
            let bytes = row(n).iter().flat_map(|v| v.to_le_bytes()).collect();
            let _none = made.insert(n.to_string(), Dense::new(bytes, None));
        }
        cut.embed(&made);
        let part = Part::of(cut).unwrap();
        let snapshot = Snapshot::default()
            .after(Version::new(1), &BTreeSet::new(), part)
            .unwrap();
        let found: Vec<(u32, f64)> = snapshot
            .nearest(&query, &vec![None], 16)
            .unwrap()
            .into_iter()
            .map(|(spot, score)| (spot.docid, score))
            .collect();
        let expected: Vec<(u32, f64)> = (16..32)
            .rev()
            .map(|n| (u32::from(n), f64::from(exact(row(n)))))
            .collect();
        assert_eq!(found, expected);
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
        assert_eq!(found(&left, "x"), ["a\0\0\0#0 x", "a\0\0#0 x", "a\0\0#1 x"]);
        let one = after(&snapshot, 2, &[("a", &[]), ("a\0\0\0", &[])]);
        assert_eq!(found(&one, "x"), ["a\0\0#0 x", "a\0\0#1 x"]);
    }
}
