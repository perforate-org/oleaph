//! Things done one after another, by the vertex each was done at.
//!
//! ```text
//! run   = group*
//! group = vertex, less the one of the group before: LEB128
//!       | how many bytes the rest takes: LEB128
//!       | thing*                            the oldest first
//! thing = version, less the run's first: LEB128
//!       | which of the run's sorts: LEB128
//!       | as Done::encode writes it
//! ```

mod sieve;

use oleaph_codec::{DecodeError, Reader};

use self::sieve::Sieve;
use super::super::Done;
use super::super::done::Sort;
use super::super::natural;
use crate::id::GlobalVertexId;

/// A thing done: at which vertex, by which version, and what.
pub(super) type Thing = (GlobalVertexId, u64, Done);

/// How many things lie between two [`Mark`]s, or more: those of a vertex lie
/// together.
const APART: usize = 32;

/// Where one may begin to look for a vertex.
#[derive(Debug, Clone, Copy)]
struct Mark {
    /// The bits of the vertex of the group before: none past it lies before.
    before: u64,
    /// Where the next group begins.
    at: usize,
}

/// Things done one after another, which never change: see the module docs.
#[derive(Debug)]
pub(super) struct Run {
    /// The versions of the oldest and the newest.
    versions: (u64, u64),
    len: usize,
    sorts: Vec<Sort>,
    groups: Vec<u8>,
    marks: Vec<Mark>,
    /// Which vertices it holds something of.
    sieve: Sieve,
}

impl Run {
    /// The run of `things`, those of each vertex in the order they were done;
    /// `None` of none.
    pub(super) fn of(mut things: Vec<Thing>) -> Option<Self> {
        let versions = || things.iter().map(|(_, version, _)| *version);
        let versions = (versions().min()?, versions().max()?);
        // It keeps the order of those of one vertex.
        things.sort_by_key(|(vertex, ..)| *vertex);
        let vertices = things.chunk_by(|one, other| one.0 == other.0).count();
        let mut run = Self {
            versions,
            len: things.len(),
            sorts: Vec::new(),
            groups: Vec::new(),
            marks: Vec::new(),
            sieve: Sieve::of(vertices),
        };
        let (mut before, mut unmarked, mut rest) = (0, APART, Vec::new());
        for group in things.chunk_by(|one, other| one.0 == other.0) {
            let Some((vertex, ..)) = group.first() else {
                continue;
            };
            if unmarked >= APART {
                let at = run.groups.len();
                run.marks.push(Mark { before, at });
                unmarked = 0;
            }
            unmarked = unmarked.saturating_add(group.len());
            run.sieve.add(*vertex);
            let bits = vertex.to_bits();
            natural::put(&mut run.groups, bits.saturating_sub(before));
            before = bits;
            rest.clear();
            for (_, version, done) in group {
                natural::put(&mut rest, version.saturating_sub(versions.0));
                natural::put(&mut rest, run.sort(done.sort()));
                done.encode(*vertex, &mut rest);
            }
            natural::put(&mut run.groups, u64::try_from(rest.len()).unwrap_or(0));
            run.groups.extend_from_slice(&rest);
        }
        run.sorts.shrink_to_fit();
        run.groups.shrink_to_fit();
        run.marks.shrink_to_fit();
        Some(run)
    }

    /// Which of its sorts `sort` is, from now on if it was none.
    fn sort(&mut self, sort: Sort) -> u64 {
        let known = self.sorts.iter().position(|known| *known == sort);
        let at = known.unwrap_or_else(|| {
            self.sorts.push(sort);
            self.sorts.len().saturating_sub(1)
        });
        u64::try_from(at).unwrap_or(u64::MAX)
    }

    /// How many things it holds.
    pub(super) const fn len(&self) -> usize {
        self.len
    }

    /// The version of the newest.
    pub(super) const fn newest(&self) -> u64 {
        self.versions.1
    }

    /// About how many bytes it takes.
    pub(super) const fn size(&self) -> usize {
        let sorts = size_of_val(self.sorts.as_slice());
        let marks = size_of_val(self.marks.as_slice());
        let whole = size_of::<Self>().saturating_add(self.groups.len());
        let lists = sorts.saturating_add(marks);
        whole
            .saturating_add(lists)
            .saturating_add(self.sieve.size())
    }

    /// All it holds, by their vertices, and those of each the oldest first.
    pub(super) fn all(&self) -> Vec<Thing> {
        let mut all = Vec::with_capacity(self.len);
        all.extend(self.groups(0).flat_map(|group| self.things(group)));
        all
    }

    /// What was done at `vertex`, the oldest first.
    pub(super) fn at(&self, vertex: GlobalVertexId) -> impl Iterator<Item = Thing> {
        let bits = vertex.to_bits();
        let group = self.sieve.may_hold(vertex).then(|| {
            let past = self.marks.partition_point(|mark| mark.before < bits);
            let mut groups = self.groups(past.saturating_sub(1));
            groups.find(|(there, _)| *there >= vertex)
        });
        let group = group.flatten().filter(|(there, _)| *there == vertex);
        group.into_iter().flat_map(|group| self.things(group))
    }

    /// Its groups from the mark `from` on: the vertex of each, and its things.
    fn groups(&self, from: usize) -> impl Iterator<Item = (GlobalVertexId, &[u8])> {
        let mark = self.marks.get(from).copied();
        let mut before = mark.map_or(0, |mark| mark.before);
        let rest = mark.and_then(|mark| self.groups.get(mark.at..));
        let mut reader = Reader::new(rest.unwrap_or_default());
        std::iter::from_fn(move || {
            before = before.saturating_add(natural::take(&mut reader).ok()?);
            let len = usize::try_from(natural::take(&mut reader).ok()?).ok()?;
            Some((GlobalVertexId::from_bits(before)?, reader.take(len).ok()?))
        })
    }

    /// The things of a group.
    fn things(&self, (vertex, things): (GlobalVertexId, &[u8])) -> impl Iterator<Item = Thing> {
        let mut reader = Reader::new(things);
        std::iter::from_fn(move || {
            let (version, done) = self.thing(vertex, &mut reader).ok()?;
            Some((vertex, version, done))
        })
    }

    /// Takes a thing done at `vertex` off the front of `reader`.
    fn thing(
        &self,
        vertex: GlobalVertexId,
        reader: &mut Reader<'_>,
    ) -> Result<(u64, Done), DecodeError> {
        let version = self.versions.0.saturating_add(natural::take(reader)?);
        let sort = usize::try_from(natural::take(reader)?).ok();
        let sort = sort.and_then(|sort| self.sorts.get(sort));
        let sort = *sort.ok_or(DecodeError::Invalid)?;
        Ok((version, Done::decode(sort, vertex, reader)?))
    }
}
