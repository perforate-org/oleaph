//! Bundles: chunks put together into one file, large enough that what a
//! place asks for each file does not weigh.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use oleaph_client::ChunkName;
use oleaph_codec::Reader;
use oleaph_seal::Keyring;

use crate::page::name::FileName;
use crate::page::{Placement, chunk, each, put_count};
use crate::sealed::{FRAME, File, Reading, Writing, damaged, frames, wide};

/// How many bytes a bundle holds at most, its index and all: so that its file
/// is no longer than 256 MiB, sealed.
const ROOM: u64 = 255 << 20;

/// How many bytes the index takes for each chunk.
const LISTED: u64 = 36;

/// How many bytes are needed at least of a bundle that is not short.
const HALF: u64 = ROOM >> 1;

/// The chunks of a bundle, in order, each with its length.
type Index = Vec<(ChunkName, u32)>;

/// A bundle being filled.
#[derive(Debug)]
pub(crate) struct Bundling {
    writing: Writing,
    index: Index,
}

impl Bundling {
    /// An empty one, in `folder`.
    pub(crate) fn new(folder: &str) -> io::Result<Self> {
        Ok(Self {
            writing: Writing::new(folder)?,
            index: Index::new(),
        })
    }

    /// Whether a chunk of `len` bytes fits beside those it holds.
    pub(crate) fn has_room(&self, len: usize) -> bool {
        let listed = u64::try_from(self.index.len()).unwrap_or(u64::MAX);
        let index = listed.saturating_add(2).saturating_mul(LISTED);
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        [self.writing.len(), index, len]
            .into_iter()
            .fold(0, u64::saturating_add)
            <= ROOM
    }

    /// Adds the chunk `name` of `bytes`, sealed with `ring`.
    pub(crate) fn push(&mut self, ring: &Keyring, name: ChunkName, bytes: &[u8]) -> io::Result<()> {
        let len = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        self.writing.push(ring, bytes)?;
        self.index.push((name, len));
        Ok(())
    }

    /// The file, and where each chunk lies.
    pub(crate) fn finish(self, ring: &Keyring) -> io::Result<(File, Vec<(ChunkName, Placement)>)> {
        let mut listed = Vec::new();
        put_count(&mut listed, self.index.len())?;
        for (name, len) in &self.index {
            listed.extend_from_slice(name.as_bytes());
            listed.extend_from_slice(&len.to_le_bytes());
        }
        let file = self.writing.finish(ring, &listed)?;
        let placed = placed(&file.name, self.index);
        Ok((file, placed))
    }
}

/// Of the bundles that chunks lie in as `needed` says, those whose chunks are
/// better packed anew.
///
/// Those are the ones of which less than half is needed, and short ones where
/// together they come to a bundle at least twice as long as each: so however
/// often this is asked, a chunk is not packed anew more than a few times.
pub(crate) fn loose(needed: impl Iterator<Item = Placement>) -> BTreeSet<FileName> {
    let mut used: BTreeMap<FileName, u64> = BTreeMap::new();
    for placed in needed {
        let bytes = used.entry(placed.bundle).or_default();
        *bytes = bytes
            .saturating_add(LISTED)
            .saturating_add(placed.len.into());
    }
    let is_sparse = |(name, bytes): &(&FileName, &u64)| {
        // The last frame may hold no more than where the index lies.
        let filled = frames(name).saturating_sub(1);
        bytes.div_ceil(wide(FRAME)).saturating_mul(2) < filled
    };
    let sparse = used.iter().filter(is_sparse).map(|(name, _)| *name);
    let mut loose: BTreeSet<_> = sparse.collect();
    let short = used.iter().filter(|(_, bytes)| **bytes < HALF);
    let mut short: Vec<_> = short.map(|(name, bytes)| (*bytes, *name)).collect();
    short.sort_unstable();
    let (mut together, mut passed) = (0_u64, Vec::new());
    for (bytes, name) in short {
        passed.push(name);
        if bytes <= together {
            loose.extend(std::mem::take(&mut passed));
        }
        together = together.saturating_add(bytes);
    }
    loose
}

/// Where the chunks that `index` lists lie in `bundle`.
fn placed(bundle: &FileName, index: Index) -> Vec<(ChunkName, Placement)> {
    let mut at = 0_u64;
    let each = index.into_iter().map(|(name, len)| {
        let bundle = *bundle;
        let placement = Placement { bundle, at, len };
        at = at.saturating_add(len.into());
        (name, placement)
    });
    each.collect()
}

/// Where each chunk of the bundle `name`, which `reading` reads, lies.
pub(crate) fn listed(
    name: &FileName,
    reading: &Reading<'_>,
) -> io::Result<Vec<(ChunkName, Placement)>> {
    let bytes = reading.index()?;
    let mut reader = Reader::new(&bytes);
    let index = each(&mut reader, |reader| Ok((chunk(reader)?, reader.read()?)));
    let index = index.and_then(|index| reader.finish().map(|()| index));
    Ok(placed(name, index.map_err(damaged)?))
}

/// A stretch of a bundle that was read, for the chunks that follow the one
/// asked for: they are put in the order of the objects, so a copy is read
/// from front to back.
#[derive(Debug, Default)]
pub(crate) struct Stretch {
    of: Option<FileName>,
    start: u64,
    bytes: Vec<u8>,
}

/// How many bytes are read at once.
const AHEAD: u64 = 8 << 20;

impl Stretch {
    /// The chunk at `placed`, if it lies in the stretch.
    pub(crate) fn chunk(&self, placed: &Placement) -> Option<&[u8]> {
        if self.of != Some(placed.bundle) {
            return None;
        }
        let start = usize::try_from(placed.at.checked_sub(self.start)?).ok()?;
        let len = usize::try_from(placed.len).ok()?;
        self.bytes.get(start..start.checked_add(len)?)
    }

    /// The stretch of the bundle `reading` reads that starts with the chunk at
    /// `placed`.
    pub(crate) fn read(reading: &Reading<'_>, placed: &Placement) -> io::Result<Self> {
        let frame = u64::try_from(FRAME).unwrap_or(u64::MAX);
        let start = placed.at.div_euclid(frame).saturating_mul(frame);
        let end = placed.at.saturating_add(placed.len.into());
        let ahead = start.saturating_add(AHEAD).min(reading.len());
        Ok(Self {
            of: Some(placed.bundle),
            start,
            bytes: reading.read(start..end.max(ahead))?,
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_client::ChunkName;
    use oleaph_seal::Keyring;

    use super::{AHEAD, Bundling, HALF, LISTED, ROOM, Stretch, listed, loose};
    use crate::page::Placement;
    use crate::page::name::FileName;
    use crate::sealed::{FRAME, Reading};

    /// Whether each of some bundles is loose, by how many bytes are needed of
    /// it and how many frames it has.
    fn are_loose<const N: usize>(bundles: [(u64, usize); N]) -> [bool; N] {
        let named = (0_u8..).zip(bundles).map(|(id, (needed, frames))| {
            let file = vec![0; frames.saturating_mul(FRAME)];
            (FileName::of([id; 16], &file), needed)
        });
        let named: Vec<_> = named.collect();
        let needed = named.iter().map(|(bundle, needed)| Placement {
            bundle: *bundle,
            at: 0,
            len: u32::try_from(needed.saturating_sub(LISTED)).unwrap(),
        });
        let found = loose(needed);
        std::array::from_fn(|at| found.contains(&named[at].0))
    }

    #[test]
    fn short_bundles_are_packed_anew_where_they_come_to_twice_each() {
        let mib = 1 << 20;
        assert_eq!(are_loose([(mib, 1)]), [false]);
        assert_eq!(are_loose([(mib, 1), (mib, 1)]), [true, true]);
        assert_eq!(are_loose([(mib, 1), (mib + 1, 1)]), [false, false]);
        assert_eq!(
            are_loose([(9 * mib, 9), (mib, 1), (2 * mib, 2), (mib, 1)]),
            [false, true, true, true]
        );
        // The longest two come to enough with what is short beside them.
        assert_eq!(
            are_loose([(mib, 1), (5 * mib, 5), (6 * mib, 6)]),
            [true, true, true]
        );
        assert_eq!(are_loose([(HALF, 1), (HALF, 1)]), [false, false]);
        assert_eq!(are_loose([(HALF - 1, 1), (HALF - 1, 1)]), [true, true]);
    }

    #[test]
    fn a_bundle_of_which_little_is_needed_is_packed_anew() {
        let frame = u64::try_from(FRAME).unwrap();
        let of = |needed| are_loose([(needed, 6)]);
        assert_eq!(of(3 * frame), [false]);
        assert_eq!(of(2 * frame), [true]);
        assert_eq!(of(2 * frame + 1), [false]);
        assert_eq!(are_loose([(LISTED + 1, 3)]), [false], "one that is full");
    }

    #[test]
    fn chunks_are_found_in_a_bundle() {
        let ring: Keyring = "01".repeat(32).parse().unwrap();
        let mut bundle = Bundling::new("a").unwrap();
        let chunks: Vec<Vec<u8>> = [
            (1, FRAME),
            (2, 5),
            (3, FRAME),
            (4, 0),
            (5, 9 * FRAME),
            (6, 7),
        ]
        .map(|(byte, len)| vec![byte; len])
        .to_vec();
        for chunk in &chunks {
            bundle.push(&ring, ChunkName::of(chunk), chunk).unwrap();
        }
        let (file, placed) = bundle.finish(&ring).unwrap();
        let part = |start: u64, len: u64| {
            let start = usize::try_from(start).unwrap();
            let len = usize::try_from(len).unwrap().min(file.bytes.len() - start);
            Ok(Some(file.bytes[start..][..len].to_vec()))
        };
        let reading = Reading::open(&ring, ("a", &file.name), &part)
            .unwrap()
            .unwrap();
        assert_eq!(listed(&file.name, &reading).unwrap(), placed);
        for (chunk, (name, at)) in chunks.iter().zip(&placed) {
            assert_eq!(*name, ChunkName::of(chunk));
            let stretch = Stretch::read(&reading, at).unwrap();
            assert_eq!(stretch.chunk(at), Some(&chunk[..]));
        }
        let first = Stretch::read(&reading, &placed[0].1).unwrap();
        let read = placed.iter().filter(|(_, at)| first.chunk(at).is_some());
        assert_eq!(read.count(), 4, "those that lie in {AHEAD} bytes");
        let third = Stretch::read(&reading, &placed[2].1).unwrap();
        assert_eq!(third.chunk(&placed[0].1), None, "it lies before");
        assert_eq!(Stretch::default().chunk(&placed[0].1), None);
    }

    #[test]
    fn a_bundle_has_room_for_its_index_too() {
        let ring: Keyring = "01".repeat(32).parse().unwrap();
        let mut bundle = Bundling::new("a").unwrap();
        let room = |held: u64| usize::try_from(ROOM - held).unwrap();
        assert!(bundle.has_room(room(2 * LISTED)));
        assert!(!bundle.has_room(room(2 * LISTED) + 1));
        bundle.push(&ring, ChunkName::of(b"abc"), b"abc").unwrap();
        assert!(bundle.has_room(room(3 * LISTED + 3)));
        assert!(!bundle.has_room(room(3 * LISTED + 3) + 1));
    }
}
