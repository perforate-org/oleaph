//! What an index of the words of texts tells of the vertices that have them.

use std::io;
use std::ops::RangeInclusive;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_gql::{Among, Criterion, IndexId, Population, Scoring};
use oleaph_graph::{GlobalVertexId, Vgp};
use oleaph_shard::Shard;
use oleaph_storage::group;

use super::Body;
use crate::remote::put_count;

/// The tag of [`Among::These`].
const THESE: u8 = 0;
/// The tag of [`Among::Best`].
const BEST: u8 = 1;

/// The tag of [`Population::All`].
const ALL: u8 = 0;
/// The tag of [`Population::Only`].
const ONLY: u8 = 1;
/// The tag of [`Population::Where`].
const WHERE: u8 = 2;

/// The tag of the answer of a node that still reads the texts.
const UNREAD: u8 = 0;
/// The tag of the answer of one that has.
const READ: u8 = 1;

/// Asks how well the texts of vertices in some partitions, whose words a node
/// has in one index, go with some words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wording {
    scoring: Scoring,
    /// The partitions of which the best are asked for, if these are.
    partitions: Vec<RangeInclusive<Vgp>>,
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

impl Body for Wording {
    /// ```text
    /// wording = u32(index) bytes(words) among counted
    /// among   = 0 vertices | 1 u32(most) count u32 (u32(first) u32(last))*
    /// counted = 0 | 1 vertices | 2 criterion
    /// ```
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let scoring = &self.scoring;
        out.extend_from_slice(&scoring.index.get().to_le_bytes());
        put_bytes(out, scoring.words.as_bytes())?;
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
        match &scoring.counted {
            Population::All => out.push(ALL),
            Population::Only(vertices) => {
                out.push(ONLY);
                put_vertices(out, vertices)?;
            }
            Population::Where(is_so) => {
                out.push(WHERE);
                is_so.encode(out)?;
            }
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let index = IndexId::new(reader.read()?);
        let words = str::from_utf8(reader.bytes()?).map_err(|_| DecodeError::Invalid)?;
        let words = Arc::from(words);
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
        let counted = match reader.read::<u8>()? {
            ALL => Population::All,
            ONLY => Population::Only(read_vertices(reader)?.into()),
            WHERE => Population::Where(Criterion::decode(reader)?),
            tag => return Err(DecodeError::Tag(tag)),
        };
        let scoring = Scoring {
            index,
            words,
            among,
            counted,
        };
        Ok(Self::new(scoring, partitions))
    }
}

impl Wording {
    /// What `scoring` asks of one shard. If that is the best, they are of the
    /// vertices in `partitions`.
    #[must_use]
    pub const fn new(scoring: Scoring, partitions: Vec<RangeInclusive<Vgp>>) -> Self {
        Self {
            scoring,
            partitions,
        }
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
        if matches!(&self.scoring.counted, Population::Only(vertices) if !vertices.iter().all(holds))
        {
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

/// How well the text of a vertex goes with the words of a [`Wording`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fit {
    vertex: GlobalVertexId,
    /// The bits of the score, which is a number greater than zero.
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

/// Writes `0`, or `1 count u32 (u64(vertex) u64(score))*`.
pub(in crate::remote) fn put_fits(out: &mut Vec<u8>, fits: Option<&[Fit]>) -> io::Result<()> {
    let Some(fits) = fits else {
        out.push(UNREAD);
        return Ok(());
    };
    out.push(READ);
    put_count(out, fits.len())?;
    for fit in fits {
        out.extend_from_slice(&fit.vertex.to_bits().to_le_bytes());
        out.extend_from_slice(&fit.score.to_le_bytes());
    }
    Ok(())
}

/// Reads what [`put_fits`] wrote.
pub(in crate::remote) fn read_fits(
    reader: &mut Reader<'_>,
) -> Result<Option<Vec<Fit>>, DecodeError> {
    match reader.read::<u8>()? {
        UNREAD => Ok(None),
        READ => {
            let fits = (0..reader.read::<u32>()?).map(|_| {
                let vertex = GlobalVertexId::decode(reader)?;
                let score = f64::from_bits(reader.read()?);
                if score > 0.0 && score.is_finite() {
                    Ok(Fit::new(vertex, score))
                } else {
                    Err(DecodeError::Invalid)
                }
            });
            fits.collect::<Result<_, _>>().map(Some)
        }
        tag => Err(DecodeError::Tag(tag)),
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{NodeId, NodeLabel};
    use oleaph_codec::Reader;
    use oleaph_gql::{Among, Criterion, IndexId, Population, Scoring};
    use oleaph_graph::{GlobalVertexId, Vgp};
    use oleaph_shard::{Epoch, Shard, ShardId, SpaceId};
    use oleaph_storage::{End, Span, group};

    use super::super::Body as _;
    use super::{Fit, Wording, put_fits, read_fits};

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
                index: IndexId::new(0x0102_0304),
                words: "a b".into(),
                among,
                counted,
            };
            let runs = runs.iter().map(|run| Vgp::new(run.0)..=Vgp::new(run.1));
            Wording::new(scoring, runs.collect())
        };
        let these = |vertices: &[GlobalVertexId], counted| {
            of(Among::These(vertices.to_vec()), counted, &[])
        };
        let best = |runs: &[(u32, u32)], counted| of(Among::Best(7), counted, runs);
        let all = Population::All;
        let labeled = Criterion::Any(vec![Criterion::Label(NodeLabel::new(9))]);
        let only = |vertices: &[GlobalVertexId]| Population::Only(vertices.into());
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
            (these(&[], Population::Where(labeled)), true),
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
        for fits in [None, Some(&[][..]), Some(&told[..])] {
            let mut out = Vec::new();
            put_fits(&mut out, fits).unwrap();
            let read = read_fits(&mut Reader::new(&out)).unwrap();
            assert_eq!(read.as_deref(), fits);
        }
        for score in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let mut out = Vec::new();
            put_fits(&mut out, Some(&[Fit::new(vertex(1, 2), score)])).unwrap();
            assert!(read_fits(&mut Reader::new(&out)).is_err(), "{score}");
        }
        assert!(read_fits(&mut Reader::new(&[2])).is_err(), "no such answer");
    }
}
