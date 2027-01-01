//! What an index of texts or vectors tells of the vertices that have them.

use std::io;
use std::ops::RangeInclusive;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_data::Likeness;
use oleaph_gql::{Among, Criterion, IndexId, Look, Population, Scoring, Topic, Vector};
use oleaph_graph::{GlobalVertexId, Vgp};
use oleaph_shard::Shard;
use oleaph_storage::{Deadline, group};

use super::Body;
use crate::remote::put_count;

/// The tag of [`Among::These`].
const THESE: u8 = 0;
/// The tag of [`Among::Best`].
const BEST: u8 = 1;

/// The tag of [`Topic::Words`].
const WORDS: u8 = 0;
/// The tag of [`Topic::Meaning`].
const MEANING: u8 = 1;
/// The tag of [`Topic::Answer`].
const ANSWER: u8 = 2;
/// The tag of a [`Topic::Vector`] that is looked for by the angle.
const ANGLE: u8 = 3;
/// That of one by the dot product.
const DOT: u8 = 4;
/// That of one by how far others are from it.
const APART: u8 = 5;

/// The tag of what a [`Population`] does not say.
const ABSENT: u8 = 0;
/// The tag of what it does, or an answer.
const PRESENT: u8 = 1;

/// The tag of the answer of a node that still reads the texts.
const UNREAD: u8 = 0;
/// The tag of the answer of one that has.
const READ: u8 = 1;

/// Asks how well the texts or vectors of vertices in some partitions, which a
/// node has in some indexes, go with a topic each, as of a moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wording {
    scoring: Scoring,
    /// The partitions of which the best are asked for, if these are.
    partitions: Vec<RangeInclusive<Vgp>>,
    moment: Deadline,
}

/// Writes `count u32 u64(vertex)*`.
fn put_vertices(out: &mut Vec<u8>, vertices: &[GlobalVertexId]) -> io::Result<()> {
    put_count(out, vertices.len())?;
    for vertex in vertices {
        out.extend_from_slice(&vertex.to_bits().to_le_bytes());
    }
    Ok(())
}

/// Reads what [`put_vertices`] wrote.
fn read_vertices(reader: &mut Reader<'_>) -> Result<Vec<GlobalVertexId>, DecodeError> {
    let vertices = (0..reader.read::<u32>()?).map(|_| GlobalVertexId::decode(reader));
    vertices.collect()
}

/// The tag of a [`Topic::Vector`] that is looked for `by` that.
const fn tag_by(by: Likeness) -> u8 {
    match by {
        Likeness::Cosine => ANGLE,
        Likeness::Dot => DOT,
        Likeness::Euclidean => APART,
    }
}

/// Writes `u32(index) topic`.
fn put_look(out: &mut Vec<u8>, look: &Look) -> io::Result<()> {
    out.extend_from_slice(&look.index.get().to_le_bytes());
    let (tag, topic) = match &look.topic {
        Topic::Words(words) => (WORDS, words.as_bytes()),
        Topic::Meaning(text) => (MEANING, text.as_bytes()),
        Topic::Vector(vector, by) => (tag_by(*by), vector.as_bytes()),
        Topic::Answer(text) => (ANSWER, text.as_bytes()),
    };
    out.push(tag);
    put_bytes(out, topic)
}

/// Reads what [`put_look`] wrote.
fn read_look(reader: &mut Reader<'_>) -> Result<Look, DecodeError> {
    let index = IndexId::new(reader.read()?);
    let (kind, bytes) = (reader.read::<u8>()?, reader.bytes()?);
    let text = || str::from_utf8(bytes).map_err(|_| DecodeError::Invalid);
    let vector = |by| {
        let vector = Vector::from_bytes(bytes).ok_or(DecodeError::Invalid)?;
        Ok::<_, DecodeError>(Topic::Vector(vector, by))
    };
    let topic = match kind {
        WORDS => Topic::Words(text()?.into()),
        MEANING => Topic::Meaning(text()?.into()),
        ANGLE => vector(Likeness::Cosine)?,
        DOT => vector(Likeness::Dot)?,
        APART => vector(Likeness::Euclidean)?,
        ANSWER => Topic::Answer(text()?.into()),
        tag => return Err(DecodeError::Tag(tag)),
    };
    Ok(Look { index, topic })
}

impl Body for Wording {
    /// ```text
    /// wording = count u32 (u32(index) topic)* among counted u64(moment)
    /// topic   = (0 | 1 | 2) bytes(text) | (3 | 4 | 5) bytes(f32*)
    /// among   = 0 vertices | 1 u32(most) count u32 (u32(first) u32(last))*
    /// counted = (0 | 1 vertices) (0 | 1 criterion)
    /// ```
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let scoring = &self.scoring;
        put_count(out, scoring.looks.len())?;
        for look in &scoring.looks {
            put_look(out, look)?;
        }
        match &scoring.among {
            Among::These(vertices) => {
                out.push(THESE);
                put_vertices(out, vertices)?;
            }
            Among::Best(most) => {
                out.push(BEST);
                out.extend_from_slice(&most.to_le_bytes());
                put_count(out, self.partitions.len())?;
                for partitions in &self.partitions {
                    out.extend_from_slice(&partitions.start().get().to_le_bytes());
                    out.extend_from_slice(&partitions.end().get().to_le_bytes());
                }
            }
        }
        if let Some(vertices) = scoring.counted.vertices() {
            out.push(PRESENT);
            put_vertices(out, vertices)?;
        } else {
            out.push(ABSENT);
        }
        if let Some(is_so) = scoring.counted.criterion() {
            out.push(PRESENT);
            is_so.encode(out)?;
        } else {
            out.push(ABSENT);
        }
        out.extend_from_slice(&self.moment.nanos().to_le_bytes());
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let looks = (0..reader.read::<u32>()?).map(|_| read_look(reader));
        let looks = looks.collect::<Result<_, _>>()?;
        let mut partitions = Vec::new();
        let among = match reader.read::<u8>()? {
            THESE => Among::These(read_vertices(reader)?),
            BEST => {
                let most = reader.read()?;
                let count = reader.read::<u32>()?;
                for _ in 0..count {
                    let [first, last] = [reader.read()?, reader.read()?].map(Vgp::new);
                    partitions.push(first..=last);
                }
                Among::Best(most)
            }
            tag => return Err(DecodeError::Tag(tag)),
        };
        let only = match reader.read::<u8>()? {
            ABSENT => Population::all(),
            PRESENT => Population::only(read_vertices(reader)?),
            tag => return Err(DecodeError::Tag(tag)),
        };
        let counted = match reader.read::<u8>()? {
            ABSENT => only,
            PRESENT => only.and(&Population::whose(Criterion::decode(reader)?)),
            tag => return Err(DecodeError::Tag(tag)),
        };
        let scoring = Scoring {
            looks,
            among,
            counted,
        };
        let moment = Deadline::from_nanos(reader.read()?);
        Ok(Self::new(scoring, partitions, moment))
    }
}

impl Wording {
    /// What `scoring` asks of one shard as of `moment`. If that is the best, they
    /// are of the vertices in `partitions`.
    #[must_use]
    pub const fn new(
        scoring: Scoring,
        partitions: Vec<RangeInclusive<Vgp>>,
        moment: Deadline,
    ) -> Self {
        Self {
            scoring,
            partitions,
            moment,
        }
    }

    /// The moment as of which it asks.
    #[must_use]
    pub const fn moment(&self) -> Deadline {
        self.moment
    }

    /// What it asks of `shard`; `None` when that does not hold every vertex that
    /// it asks about.
    #[must_use]
    pub fn asked_of(&self, shard: &Shard) -> Option<&Scoring> {
        self.is_held_by(shard).then_some(&self.scoring)
    }

    fn is_held_by(&self, shard: &Shard) -> bool {
        let held = shard.keys();
        let holds = |vertex: &GlobalVertexId| group::holds_partition(held, vertex.vgp());
        let counted = self.scoring.counted.vertices().unwrap_or_default();
        if !counted.iter().all(holds) {
            return false;
        }
        match &self.scoring.among {
            Among::These(vertices) => vertices.iter().all(holds),
            Among::Best(_) => self
                .partitions
                .iter()
                .all(|partitions| group::holds_partitions(held, partitions)),
        }
    }
}

/// How well what a vertex has goes with the topic of a [`Wording`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fit {
    vertex: GlobalVertexId,
    /// The bits of the score, which is a number.
    score: u64,
}

impl Fit {
    /// That of `vertex`, whose score is `score`.
    #[must_use]
    pub const fn new(vertex: GlobalVertexId, score: f64) -> Self {
        Self {
            vertex,
            score: score.to_bits(),
        }
    }

    /// The vertex.
    #[must_use]
    pub const fn vertex(self) -> GlobalVertexId {
        self.vertex
    }

    /// The score: the greater, the better.
    #[must_use]
    pub const fn score(self) -> f64 {
        f64::from_bits(self.score)
    }
}

/// What tells a model that embeds texts from all others.
pub type ModelDigest = [u8; 32];

/// What the indexes of a shard tell to a [`Wording`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Fits {
    model: Option<ModelDigest>,
    /// Those of each look, in their order.
    each: Vec<Vec<Fit>>,
}

impl Fits {
    /// Those that `each` look found, in their order, the best first where these were
    /// asked for.
    #[must_use]
    pub const fn new(each: Vec<Vec<Fit>>) -> Self {
        Self { model: None, each }
    }

    /// The same, as `model` has it: how another has it does not compare.
    #[must_use]
    pub fn by(self, model: ModelDigest) -> Self {
        Self {
            model: Some(model),
            ..self
        }
    }

    /// The model that tells, if one does.
    #[must_use]
    pub const fn model(&self) -> Option<ModelDigest> {
        self.model
    }

    /// Those of each look.
    #[must_use]
    pub fn each(&self) -> &[Vec<Fit>] {
        &self.each
    }
}

/// Writes `0`, or `1 (0 | 1 model) count u32 (count u32 (u64(vertex) u64(score))*)*`.
pub(in crate::remote) fn put_fits(out: &mut Vec<u8>, fits: Option<&Fits>) -> io::Result<()> {
    let Some(fits) = fits else {
        out.push(UNREAD);
        return Ok(());
    };
    out.push(READ);
    if let Some(model) = fits.model {
        out.push(PRESENT);
        out.extend_from_slice(&model);
    } else {
        out.push(ABSENT);
    }
    put_count(out, fits.each.len())?;
    for found in &fits.each {
        put_count(out, found.len())?;
        for fit in found {
            out.extend_from_slice(&fit.vertex.to_bits().to_le_bytes());
            out.extend_from_slice(&fit.score.to_le_bytes());
        }
    }
    Ok(())
}

/// Reads what one look found, as [`put_fits`] wrote it.
fn read_found(reader: &mut Reader<'_>) -> Result<Vec<Fit>, DecodeError> {
    let fits = (0..reader.read::<u32>()?).map(|_| {
        let vertex = GlobalVertexId::decode(reader)?;
        let score = f64::from_bits(reader.read()?);
        if score.is_finite() {
            Ok(Fit::new(vertex, score))
        } else {
            Err(DecodeError::Invalid)
        }
    });
    fits.collect()
}

/// Reads what [`put_fits`] wrote.
pub(in crate::remote) fn read_fits(reader: &mut Reader<'_>) -> Result<Option<Fits>, DecodeError> {
    match reader.read::<u8>()? {
        UNREAD => Ok(None),
        READ => {
            let model = match reader.read::<u8>()? {
                ABSENT => None,
                PRESENT => Some(reader.read()?),
                tag => return Err(DecodeError::Tag(tag)),
            };
            let each = (0..reader.read::<u32>()?).map(|_| read_found(reader));
            let each = each.collect::<Result<_, _>>()?;
            Ok(Some(Fits { model, each }))
        }
        tag => Err(DecodeError::Tag(tag)),
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{NodeId, NodeLabel};
    use oleaph_codec::Reader;
    use oleaph_data::Likeness;
    use oleaph_gql::{Among, Criterion, IndexId, Look, Population, Scoring, Topic};
    use oleaph_graph::{GlobalVertexId, Vgp};
    use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
    use oleaph_storage::{Deadline, End, Span, group};

    use super::super::Body as _;
    use super::{Fit, Fits, Wording, put_fits, read_fits};

    fn vertex(vgp: u32, node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node))
    }

    #[test]
    fn a_wording_says_what_it_asks_and_of_which_shard() {
        let [first, past] = [2, 5].map(|vgp| group::beside(Vgp::new(vgp)).to_vec());
        let span = Span::new(first, End::Before(past)).unwrap();
        let shard = Shard::new(SpaceId::DEFAULT, ShardId::FIRST, span, Epoch::ZERO);
        let of = |among, counted, runs: &[(u32, u32)]| {
            let scoring = Scoring {
                looks: vec![
                    Look {
                        index: IndexId::new(0x0102_0304),
                        topic: Topic::Words("a b".into()),
                    },
                    Look {
                        index: IndexId::new(5),
                        topic: Topic::Meaning("a".into()),
                    },
                ],
                among,
                counted,
            };
            let runs = runs.iter().map(|run| Vgp::new(run.0)..=Vgp::new(run.1));
            Wording::new(scoring, runs.collect(), Deadline::from_nanos(5))
        };
        let these = |vertices: &[GlobalVertexId], counted| {
            of(Among::These(vertices.to_vec()), counted, &[])
        };
        let best = |runs: &[(u32, u32)], counted| of(Among::Best(7), counted, runs);
        let all = Population::all();
        let labeled = Criterion::Any(vec![Criterion::Label(NodeLabel::new(9))]);
        let only = |vertices: &[GlobalVertexId]| Population::only(vertices.iter().copied());
        for (wording, is_held) in [
            (these(&[], all.clone()), true),
            (
                these(&[vertex(2, 1), vertex(4, u32::MAX)], all.clone()),
                true,
            ),
            (these(&[vertex(2, 1), vertex(5, 1)], all.clone()), false),
            (best(&[], all.clone()), true),
            (best(&[(2, 3), (4, 4)], all.clone()), true),
            (best(&[(2, 3), (4, 5)], all), false),
            (best(&[(2, 3)], only(&[vertex(3, 1)])), true),
            (best(&[(2, 3)], only(&[vertex(5, 1)])), false),
            (these(&[], only(&[])), true),
            (these(&[], Population::whose(labeled.clone())), true),
            (
                these(&[], Population::whose(labeled).and(&only(&[vertex(5, 1)]))),
                false,
            ),
        ] {
            assert_eq!(wording.asked_of(&shard).is_some(), is_held, "{wording:?}");
            let mut out = Vec::new();
            wording.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            assert_eq!(Wording::decode(&mut reader), Ok(wording));
            assert_eq!(reader.finish(), Ok(()));
        }
    }

    #[test]
    fn fits_come_back_and_nothing_that_is_no_score() {
        let told = [Fit::new(vertex(1, 2), 0.5), Fit::new(vertex(0, 0), 3.0)];
        let scores = told.map(|fit| fit.score().to_bits());
        assert_eq!(scores, [0.5, 3.0].map(f64::to_bits));
        let told = Fits::new(vec![told.to_vec(), Vec::new(), told[1..].to_vec()]);
        for fits in [
            None,
            Some(Fits::default()),
            Some(told.clone()),
            Some(told.by([7; 32])),
        ] {
            let mut out = Vec::new();
            put_fits(&mut out, fits.as_ref()).unwrap();
            let mut reader = Reader::new(&out);
            assert_eq!(read_fits(&mut reader), Ok(fits));
            assert_eq!(reader.finish(), Ok(()));
        }
        for score in [f64::NAN, f64::INFINITY] {
            let mut out = Vec::new();
            let fits = Fits::new(vec![vec![Fit::new(vertex(1, 2), score)]]);
            put_fits(&mut out, Some(&fits)).unwrap();
            assert!(read_fits(&mut Reader::new(&out)).is_err(), "{score}");
        }
        assert!(read_fits(&mut Reader::new(&[2])).is_err(), "no such answer");
        assert!(
            read_fits(&mut Reader::new(&[1, 2])).is_err(),
            "no such model"
        );
    }

    #[test]
    fn each_topic_comes_back_as_what_it_is() {
        let topics = [
            Topic::Words("a".into()),
            Topic::Meaning("a".into()),
            Topic::Vector(vec![0.5, -1.0].into(), Likeness::Cosine),
            Topic::Vector(vec![0.5, -1.0].into(), Likeness::Dot),
            Topic::Vector(vec![0.5, -1.0].into(), Likeness::Euclidean),
            Topic::Answer("a".into()),
        ];
        for topic in topics {
            let scoring = Scoring {
                looks: vec![Look {
                    index: IndexId::new(1),
                    topic: topic.clone(),
                }],
                among: Among::Best(1),
                counted: Population::all(),
            };
            let mut out = Vec::new();
            let wording = Wording::new(scoring, Vec::new(), Deadline::ZERO);
            wording.encode(&mut out).unwrap();
            let read = Wording::decode(&mut Reader::new(&out)).unwrap();
            assert_eq!(read, wording);
            out[8] = 6;
            assert!(
                Wording::decode(&mut Reader::new(&out)).is_err(),
                "no such topic"
            );
        }
    }
}
