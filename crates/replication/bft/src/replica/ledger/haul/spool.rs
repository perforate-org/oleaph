//! Where what a member took of a state waits until all of it is there: in a
//! file, with what it is, so that the member goes on with it should it stop
//! before that.

use std::io;
use std::num::NonZeroU32;
use std::path::PathBuf;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::{Twig, cut};
use oleaph_storage::{Fielded, StateLeaves};
use oleaph_wal::disk::{Pile, Piled};

use crate::checkpoint::ChunkHash;
use crate::replica::states::undecodable;
use crate::wire::{put_count, read_count};

/// Where the parts of a state that a member took wait.
#[derive(Debug, Default)]
pub(crate) enum Spool {
    /// In memory.
    #[default]
    Here,
    /// In the file at this path, not opened yet.
    At(PathBuf),
    /// In this file.
    There(Pile),
}

/// What waits in a [`Spool`].
#[derive(Debug, Clone)]
pub(crate) enum Spooled<T = StateLeaves> {
    Here(T),
    There(Extents),
}

/// Some bytes of a file, one run after another.
#[derive(Debug, Clone)]
pub(crate) struct Extents {
    piled: Piled,
    /// Where each starts, and how long it is.
    runs: Vec<(u64, u32)>,
}

/// What a [`Spool`] held when its member stopped.
#[derive(Debug)]
pub(crate) enum Waited {
    /// The leaves of this subtree.
    Keys(Twig, Spooled),
    Chunk(ChunkHash, Spooled<Vec<u8>>),
}

/// What can wait in a file.
pub(crate) trait Waits: Sized {
    /// About how many bytes it takes in memory.
    fn weigh(&self) -> usize;

    /// What was written as `bytes`.
    ///
    /// # Errors
    ///
    /// When they are none.
    fn of(bytes: Vec<u8>) -> io::Result<Self>;
}

impl Waits for StateLeaves {
    fn weigh(&self) -> usize {
        let sizes = self.iter();
        sizes
            .map(|(label, content)| label.len().saturating_add(content.len()))
            .sum()
    }

    fn of(bytes: Vec<u8>) -> io::Result<Self> {
        let mut reader = Reader::new(&bytes);
        let mut leaves = Self::new();
        while reader.remaining() > 0 {
            let label = reader.bytes().map_err(undecodable)?.to_vec();
            let content = reader.bytes().map_err(undecodable)?.to_vec();
            leaves.push((label, content));
        }
        Ok(leaves)
    }
}

/// The bytes to write for `leaves`, each its label before its content: those
/// of two runs, one after the other, are those of both together.
fn bytes_of(leaves: &[(Vec<u8>, Vec<u8>)]) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for (label, content) in leaves {
        put_bytes(&mut bytes, label)?;
        put_bytes(&mut bytes, content)?;
    }
    Ok(bytes)
}

/// A chunk.
impl Waits for Vec<u8> {
    fn weigh(&self) -> usize {
        self.len()
    }

    fn of(bytes: Vec<u8>) -> io::Result<Self> {
        Ok(bytes)
    }
}

/// What the file says of something in it, before that.
#[derive(Debug)]
enum Head {
    /// What follows are the leaves of this subtree.
    Keys(Twig),
    /// What follows is this chunk.
    Chunk(ChunkHash),
    /// The leaves of this subtree are in these runs, which came before.
    Joined(Twig, Vec<(u64, u32)>),
}

impl Head {
    /// Writes 0 and the subtree, 1 and the hash, or 2, the subtree, how many
    /// runs there are, `u32`, and for each where it starts, `u64`, and how
    /// long it is, `u32`.
    fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            Self::Keys(twig) => {
                out.push(0);
                twig.encode(&mut out)?;
            }
            Self::Chunk(hash) => {
                out.push(1);
                out.extend(hash.as_bytes());
            }
            Self::Joined(twig, runs) => {
                out.push(2);
                twig.encode(&mut out)?;
                put_count(&mut out, runs.len())?;
                for (at, len) in runs {
                    out.extend(at.to_le_bytes());
                    out.extend(len.to_le_bytes());
                }
            }
        }
        Ok(out)
    }

    /// Reads what [`Head::encode`] wrote.
    fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let head = match reader.read::<u8>()? {
            0 => Self::Keys(Twig::decode(&mut reader)?),
            1 => Self::Chunk(ChunkHash::new(reader.read()?)),
            2 => {
                let twig = Twig::decode(&mut reader)?;
                let runs =
                    (0..read_count(&mut reader)?).map(|_| Ok((reader.read()?, reader.read()?)));
                Self::Joined(twig, runs.collect::<Result<_, _>>()?)
            }
            tag => return Err(DecodeError::Tag(tag)),
        };
        reader.finish()?;
        Ok(head)
    }

    /// Adds it to `pile`, after its length, `u32`, then the length of `body`,
    /// `u32`, and that: says where that starts.
    fn add(&self, pile: &mut Pile, body: &[u8]) -> io::Result<(u64, u32)> {
        let mut record = Vec::new();
        put_bytes(&mut record, &self.encode()?)?;
        let before = record.len().saturating_add(Self::LEN);
        put_bytes(&mut record, body)?;
        let at = pile.add(&record)?;
        let before = u64::try_from(before).map_err(io::Error::other)?;
        let len = u32::try_from(body.len()).map_err(io::Error::other)?;
        Ok((at.saturating_add(before), len))
    }

    /// How many bytes a length takes.
    const LEN: usize = 4;

    /// Reads the one at `at` of `piled`, which ends at `end`: with the run of
    /// what follows it.
    fn read(piled: &Piled, at: u64, end: u64) -> io::Result<(Self, (u64, u32))> {
        let (starts, len) = part(piled, at, end)?;
        let bytes = piled.read(starts, usize::try_from(len).map_err(io::Error::other)?)?;
        let head = Self::decode(&bytes).map_err(undecodable)?;
        let after = starts.saturating_add(u64::from(len));
        Ok((head, part(piled, after, end)?))
    }
}

/// What the length at `at` of `piled`, which ends at `end`, says: where what
/// follows starts, and how long it is.
fn part(piled: &Piled, at: u64, end: u64) -> io::Result<(u64, u32)> {
    let starts = at.saturating_add(4);
    let len = (starts <= end)
        .then(|| piled.read(at, Head::LEN))
        .transpose()?;
    let len = len.and_then(|len| len.first_chunk().copied().map(u32::from_le_bytes));
    // None is longer than what follows, whatever its length says.
    let len = len.filter(|len| starts.saturating_add(u64::from(*len)) <= end);
    let len = len.ok_or(io::ErrorKind::UnexpectedEof)?;
    Ok((starts, len))
}

impl Spool {
    /// One whose file is at `path`.
    pub(crate) const fn new(path: PathBuf) -> Self {
        Self::At(path)
    }

    /// What it held when the member stopped, in the order that came.
    pub(crate) fn waited(&mut self) -> Vec<Waited> {
        let is_there = matches!(self, Self::At(path) if path.exists());
        let Some(pile) = is_there.then(|| self.pile()).flatten() else {
            return Vec::new();
        };
        let (piled, end) = (pile.piled(), pile.end());
        let (mut waited, mut at) = (Vec::new(), Pile::START);
        while let Ok((head, run)) = Head::read(&piled, at, end) {
            at = run.0.saturating_add(u64::from(run.1));
            let there = |runs| Extents {
                piled: piled.clone(),
                runs,
            };
            waited.push(match head {
                Head::Keys(twig) => Waited::Keys(twig, Spooled::There(there(vec![run]))),
                Head::Chunk(hash) => Waited::Chunk(hash, Spooled::There(there(vec![run]))),
                Head::Joined(twig, runs) => Waited::Keys(twig, Spooled::There(there(runs))),
            });
        }
        // What is added next would not be found after one that is not whole.
        if pile.cut(at).is_err() {
            self.clear();
            return Vec::new();
        }
        waited
    }

    /// Its file, if it may have one and that can be opened.
    fn pile(&mut self) -> Option<&mut Pile> {
        if let Self::At(path) = self {
            *self = Self::There(Pile::open(path).ok()?);
        }
        match self {
            Self::There(pile) => Some(pile),
            Self::Here | Self::At(_) => None,
        }
    }

    /// Writes `body` down, which is what `head` says.
    fn add(&mut self, head: &Head, body: &[u8]) -> Option<Extents> {
        let pile = self.pile()?;
        let run = head.add(pile, body).ok()?;
        Some(Extents {
            piled: pile.piled(),
            runs: vec![run],
        })
    }

    /// Has `leaves`, those of `twig`, wait: in memory when the file cannot be
    /// written.
    pub(crate) fn leaves(&mut self, twig: &Twig, leaves: StateLeaves) -> Spooled {
        let bytes = bytes_of(&leaves).ok();
        let there = bytes.and_then(|bytes| self.add(&Head::Keys(twig.clone()), &bytes));
        there.map_or_else(|| Spooled::Here(leaves), Spooled::There)
    }

    /// Has `bytes`, the chunk `hash`, wait, likewise.
    pub(crate) fn chunk(&mut self, hash: ChunkHash, bytes: Vec<u8>) -> Spooled<Vec<u8>> {
        let there = self.add(&Head::Chunk(hash), &bytes);
        there.map_or_else(|| Spooled::Here(bytes), Spooled::There)
    }

    /// `parts`, which make `twig` side by side, as one: `None` when they do not
    /// wait in one place, or that cannot be written down.
    pub(crate) fn join(&mut self, twig: &Twig, parts: &[&Spooled]) -> Option<Spooled> {
        let runs = parts.iter().map(|part| match part {
            Spooled::There(extents) => Some(extents.runs.iter().copied()),
            Spooled::Here(_) => None,
        });
        if let Some(runs) = runs.collect::<Option<Vec<_>>>() {
            let Self::There(pile) = self else {
                return None;
            };
            let runs = Extents::joined(runs.into_iter().flatten());
            let _nothing = Head::Joined(twig.clone(), runs.clone())
                .add(pile, &[])
                .ok()?;
            let piled = pile.piled();
            return Some(Spooled::There(Extents { piled, runs }));
        }
        let here = parts.iter().map(|part| match part {
            Spooled::Here(leaves) => Some(leaves.as_slice()),
            Spooled::There(_) => None,
        });
        let here = here.collect::<Option<Vec<_>>>()?;
        Some(Spooled::Here(here.concat()))
    }

    /// Forgets what waits: whoever has some of it still can read that.
    pub(crate) fn clear(&mut self) {
        let path = match std::mem::take(self) {
            Self::Here => return,
            Self::At(path) => {
                if path.exists() {
                    let _gone = std::fs::remove_file(&path);
                }
                path
            }
            Self::There(pile) => {
                let path = pile.path().to_path_buf();
                let _gone = pile.remove();
                path
            }
        };
        *self = Self::At(path);
    }
}

impl Extents {
    /// How many bytes they are.
    fn len(&self) -> usize {
        let sizes = self.runs.iter().map(|(_, len)| usize::try_from(*len));
        sizes
            .map(|size| size.unwrap_or(usize::MAX))
            .fold(0, usize::saturating_add)
    }

    /// `runs`, those that adjoin as one.
    fn joined(runs: impl Iterator<Item = (u64, u32)>) -> Vec<(u64, u32)> {
        let mut joined: Vec<(u64, u32)> = Vec::new();
        for (at, len) in runs {
            if let Some(last) = joined.last_mut()
                && last.0.saturating_add(u64::from(last.1)) == at
                && let Some(both) = last.1.checked_add(len)
            {
                last.1 = both;
            } else {
                joined.push((at, len));
            }
        }
        joined
    }

    /// Cuts off the first `len` bytes of them.
    fn split_off_front(&mut self, mut len: u32) -> Self {
        let (mut front, mut rest) = (Vec::new(), Vec::new());
        for &(at, long) in &self.runs {
            let taken = long.min(len);
            len = len.saturating_sub(taken);
            if taken > 0 {
                front.push((at, taken));
            }
            let left = NonZeroU32::new(long.saturating_sub(taken));
            rest.extend(left.map(|left| (at.saturating_add(u64::from(taken)), left.get())));
        }
        self.runs = rest;
        Self {
            piled: self.piled.clone(),
            runs: front,
        }
    }

    fn read(&self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(self.len());
        for (at, len) in &self.runs {
            let len = usize::try_from(*len).map_err(io::Error::other)?;
            bytes.extend(self.piled.read(*at, len)?);
        }
        Ok(bytes)
    }
}

impl<T: Waits + Clone> Spooled<T> {
    /// What waits.
    ///
    /// # Errors
    ///
    /// When the file cannot be read.
    pub(crate) fn read(&self) -> io::Result<T> {
        match self {
            Self::Here(it) => Ok(it.clone()),
            Self::There(extents) => T::of(extents.read()?),
        }
    }

    /// About how many bytes it is to read.
    pub(crate) fn weigh(&self) -> usize {
        match self {
            Self::Here(it) => it.weigh(),
            Self::There(extents) => extents.len(),
        }
    }
}

impl Spooled {
    /// It in subtrees of `most` leaves at most, each where it is.
    ///
    /// # Errors
    ///
    /// When it cannot be read.
    pub(crate) fn runs(&self, most: usize) -> io::Result<Vec<(Twig, Self)>> {
        let leaves = self.read()?;
        let mut rest = match self {
            Self::Here(_) => None,
            Self::There(extents) => Some(extents.clone()),
        };
        let runs = cut(&leaves, |(label, _)| label, |run| run.len() <= most);
        let runs = runs.into_iter().filter_map(|run| {
            let twig = Twig::over(run, Fielded::named)?;
            let Some(rest) = &mut rest else {
                return Some(Ok((twig, Self::Here(run.to_vec()))));
            };
            let len = bytes_of(run).map(|bytes| bytes.len());
            let len = len.and_then(|len| u32::try_from(len).map_err(io::Error::other));
            Some(len.map(|len| (twig, Self::There(rest.split_off_front(len)))))
        });
        runs.collect()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::merkle::Twig;
    use oleaph_storage::{Fielded, StateLeaves};

    use super::{Head, Spool, Spooled, Waited};
    use crate::checkpoint::ChunkHash;

    /// The versions of a key that version `at` alone wrote, encoded.
    fn wrote(at: u8) -> Vec<u8> {
        [&[1, 0, 0, 0, at, 0, 0, 0, 0, 0, 0, 0, 1][..], &[0; 4]].concat()
    }

    /// The keys `keys`, and their subtree.
    fn held(keys: std::ops::Range<u8>, content: u8) -> (Twig, StateLeaves) {
        let leaves: StateLeaves = keys.map(|key| (vec![key], wrote(content))).collect();
        (Twig::over(&leaves, Fielded::named).unwrap(), leaves)
    }

    #[test]
    fn what_waits_is_read_in_any_order_and_after_its_file_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("waits");
        for (mut spool, is_there) in [(Spool::default(), false), (Spool::new(path.clone()), true)] {
            let all: Vec<_> = (0..4).map(|at| held(at * 8..at * 8 + 8, at)).collect();
            let kept: Vec<_> = all
                .iter()
                .map(|(twig, leaves)| spool.leaves(twig, leaves.clone()))
                .collect();
            let chunk = spool.chunk(ChunkHash::of(b"chunk"), b"chunk".to_vec());
            assert_eq!(path.exists(), is_there);
            spool.clear();
            assert!(!path.exists());
            for at in [3, 0, 2, 2] {
                assert_eq!(kept[at].read().unwrap(), all[at].1);
                assert_eq!(matches!(kept[at], Spooled::There(_)), is_there);
            }
            assert_eq!(chunk.read().unwrap(), b"chunk");
            assert_eq!(chunk.weigh(), 5);
        }
    }

    #[test]
    fn one_whose_file_cannot_be_made_keeps_it_in_memory() {
        let gone = tempfile::tempdir().unwrap().path().join("gone/waits");
        let mut spool = Spool::new(gone);
        assert!(spool.waited().is_empty());
        let (twig, leaves) = held(0..8, 1);
        let kept = spool.leaves(&twig, leaves.clone());
        assert!(matches!(&kept, Spooled::Here(here) if *here == leaves));
        let chunk = spool.chunk(ChunkHash::of(b"chunk"), b"chunk".to_vec());
        assert!(matches!(chunk, Spooled::Here(_)));
    }

    #[test]
    fn parts_side_by_side_go_as_one_and_come_apart_again() {
        let dir = tempfile::tempdir().unwrap();
        for mut spool in [Spool::default(), Spool::new(dir.path().join("waits"))] {
            let (whole, all) = held(0..32, 1);
            let parts: Vec<_> = [16..32, 0..8, 8..16]
                .into_iter()
                .map(|keys| held(keys, 1))
                .collect();
            let kept: Vec<_> = parts
                .iter()
                .map(|(twig, leaves)| spool.leaves(twig, leaves.clone()))
                .collect();
            let one = spool.join(&whole, &[&kept[1], &kept[2], &kept[0]]).unwrap();
            assert_eq!(one.read().unwrap(), all);
            if let Spooled::There(extents) = &one {
                assert_eq!(extents.runs.len(), 3, "each after what says what it is");
            }
            let runs = one.runs(4).unwrap();
            assert_eq!(runs.len(), 8);
            let in_runs = |(_, leaves): &(Twig, Spooled)| match leaves {
                Spooled::There(extents) => extents.runs.len(),
                Spooled::Here(_) => 1,
            };
            assert!(runs.iter().all(|run| in_runs(run) == 1), "none of no bytes");
            for ((twig, leaves), at) in runs.iter().zip(0_u8..) {
                let (own, part) = held(at * 4..at * 4 + 4, 1);
                assert_eq!((twig, leaves.read().unwrap()), (&own, part));
            }
            // Those that adjoin in the file are one run again.
            let halves: Vec<_> = runs[..4].iter().map(|(_, leaves)| leaves).collect();
            let half = spool.join(&held(0..16, 1).0, &halves).unwrap();
            assert_eq!(half.read().unwrap(), all[..16]);
            if let Spooled::There(extents) = &half {
                assert_eq!(extents.runs.len(), 2);
            }
        }
        let mut here = Spool::default();
        let (twig, leaves) = held(0..8, 1);
        let here = here.leaves(&twig, leaves.clone());
        let mut there = Spool::new(dir.path().join("other"));
        let there_too = there.leaves(&twig, leaves);
        assert!(
            there.join(&twig, &[&here, &there_too]).is_none(),
            "in two places"
        );
    }

    /// The bytes of a pile are on the disk for sure once so many more came.
    const SURE: usize = 8 << 20;

    #[test]
    fn what_is_on_the_disk_is_there_for_the_next_that_runs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("waits");
        assert!(Spool::new(path.clone()).waited().is_empty());
        assert!(!path.exists(), "nothing to go on with");
        let mut spool = Spool::new(path.clone());
        let [(one, first), (two, second)] = [0..8, 8..16].map(|keys| held(keys, 1));
        let (whole, all) = held(0..16, 1);
        let parts = [spool.leaves(&one, first), spool.leaves(&two, second)];
        let _both = spool.join(&whole, &[&parts[0], &parts[1]]).unwrap();
        let fill = |into: &mut Spool, with| {
            let bytes = vec![with; SURE];
            into.chunk(ChunkHash::of(&bytes), bytes)
        };
        for with in [1, 2] {
            let _long = fill(&mut spool, with);
        }
        drop(spool);
        let waited = Spool::new(path.clone()).waited();
        let [
            Waited::Keys(a, left),
            Waited::Keys(b, _),
            Waited::Keys(both, joined),
            Waited::Chunk(hash, chunk),
        ] = waited.as_slice()
        else {
            panic!("all that was sure: {waited:?}");
        };
        assert_eq!((a, b, both), (&one, &two, &whole));
        assert_eq!(left.read().unwrap(), all[..8]);
        assert_eq!(joined.read().unwrap(), all);
        assert_eq!(*hash, ChunkHash::of(&chunk.read().unwrap()));
        // What goes on after those is found too, and nothing after what is
        // not whole.
        let mut next = Spool::new(path.clone());
        assert_eq!(next.waited().len(), 4);
        let Spool::There(pile) = &mut next else {
            panic!("it is open");
        };
        let _broken = pile.add(&[7; 100]).unwrap();
        for with in [3, 4] {
            let _long = fill(&mut next, with);
        }
        drop(next);
        for _ in 0..2 {
            assert_eq!(Spool::new(path.clone()).waited().len(), 4);
        }
        Spool::new(path.clone()).clear();
        assert!(!path.exists());
    }

    #[test]
    fn what_says_what_is_in_a_file_is_read_as_it_was_written() {
        let (twig, _) = held(0..8, 1);
        let runs = vec![(1 << 40, 7), (3, u32::MAX)];
        for head in [
            Head::Keys(twig.clone()),
            Head::Chunk(ChunkHash::of(b"chunk")),
            Head::Joined(twig, runs),
        ] {
            let mut bytes = head.encode().unwrap();
            assert_eq!(
                format!("{:?}", Head::decode(&bytes).unwrap()),
                format!("{head:?}")
            );
            bytes.push(0);
            assert!(Head::decode(&bytes).is_err());
        }
        assert!(Head::decode(&[3]).is_err());
    }
}
