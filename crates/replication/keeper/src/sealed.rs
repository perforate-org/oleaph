//! A file as it is put at a place: its contents in frames of a mebibyte,
//! each sealed by itself, in a content addressable archive ([`car`]).
//!
//! ```text
//! contents | index | zeros, to blur the length | index's start u64 | its end u64
//! ```
//!
//! A frame is sealed for the file's id and its number there, and the last
//! one as the last: none is taken for another, and a file cut short does not
//! open. Every frame but the last is as long as the others, so where one
//! lies follows from its number, and a part of a file is read alone.

use std::ops::Range;
use std::{io, iter};

use oleaph_seal::{Keyring, OVERHEAD};

use crate::name::{FileName, hex};
use car::HEADER;

pub(crate) mod bundle;
mod car;

/// How many bytes a frame holds.
pub(crate) const FRAME: usize = 1 << 20;

/// How many bytes of the file each frame but the last takes: its length, in
/// three bytes, its name and itself, sealed.
const BLOCK: usize = 3 + 36 + FRAME + OVERHEAD;

/// How many bytes the end of the last frame takes, which says where the
/// index is.
const TRAILER: usize = 16;

/// A file, ready to be put.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct File {
    pub name: FileName,
    pub bytes: Vec<u8>,
}

/// A file being written.
#[derive(Debug)]
pub(crate) struct Writing {
    /// What its frames are sealed for, but for their number.
    place: String,
    id: [u8; 16],
    bytes: Vec<u8>,
    /// What the frame after those written holds so far.
    frame: Vec<u8>,
    /// How many frames are written.
    frames: u64,
    /// How many bytes it holds.
    len: u64,
}

impl Writing {
    /// A new file in `folder`, with an id no other has.
    pub(crate) fn new(folder: &str) -> io::Result<Self> {
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(io::Error::other)?;
        Ok(Self {
            place: format!("{folder}/{}", hex(&id)),
            id,
            // Its root is the last block, not known yet.
            bytes: car::header(&[0; 36]),
            frame: Vec::new(),
            frames: 0,
            len: 0,
        })
    }

    /// How many bytes it holds.
    pub(crate) const fn len(&self) -> u64 {
        self.len
    }

    /// Adds `piece` to what it holds, sealed with `ring`.
    pub(crate) fn push(&mut self, ring: &Keyring, piece: &[u8]) -> io::Result<()> {
        let room = FRAME.saturating_sub(self.frame.len());
        let (first, rest) = piece.split_at(room.min(piece.len()));
        let parts = iter::once(first).chain(rest.chunks(FRAME));
        for part in parts.filter(|part| !part.is_empty()) {
            // A full frame waits for what follows it: the last is not
            // written here.
            if self.frame.len() == FRAME {
                self.seal(ring)?;
            }
            self.frame.extend_from_slice(part);
            self.len = self.len.saturating_add(part.len().try_into().unwrap_or(0));
        }
        Ok(())
    }

    /// Ends it with `index`.
    pub(crate) fn finish(mut self, ring: &Keyring, index: &[u8]) -> io::Result<File> {
        let start = self.len;
        self.push(ring, index)?;
        let end = self.len;
        if self.frame.len() > FRAME.saturating_sub(TRAILER) {
            self.frame.resize(FRAME, 0);
            self.seal(ring)?;
        }
        let blurred = blurred(self.frame.len().saturating_add(TRAILER)).min(FRAME);
        self.frame.resize(blurred.saturating_sub(TRAILER), 0);
        self.frame.extend_from_slice(&start.to_le_bytes());
        self.frame.extend_from_slice(&end.to_le_bytes());
        let place = format!("{}/{}/last", self.place, self.frames);
        let sealed = ring.seal(&place, &self.frame).map_err(io::Error::other)?;
        let root = car::put_block(&mut self.bytes, &sealed);
        let header = car::header(&root);
        for (byte, named) in self.bytes.iter_mut().zip(header) {
            *byte = named;
        }
        Ok(File {
            name: FileName::of(self.id, &self.bytes),
            bytes: self.bytes,
        })
    }

    /// Writes the frame, which is full.
    fn seal(&mut self, ring: &Keyring) -> io::Result<()> {
        let place = format!("{}/{}", self.place, self.frames);
        let sealed = ring.seal(&place, &self.frame).map_err(io::Error::other)?;
        let _name = car::put_block(&mut self.bytes, &sealed);
        self.frame.clear();
        self.frames = self.frames.saturating_add(1);
        Ok(())
    }
}

/// `len` rounded up as Padmé does (Nikitin et al., PETS 2019): by at most an
/// eighth, and so that few lengths are left to tell files apart by.
fn blurred(len: usize) -> usize {
    let Some(exponent) = len.checked_ilog2().filter(|exponent| *exponent > 0) else {
        return len;
    };
    let kept = exponent.ilog2().saturating_add(1);
    let unit = 1_usize << exponent.saturating_sub(kept);
    len.div_ceil(unit).saturating_mul(unit)
}

/// What reads parts of a file: from where on, and how many bytes.
pub(crate) type Part<'a> = dyn Fn(u64, u64) -> io::Result<Option<Vec<u8>>> + 'a;

/// A file being read.
pub(crate) struct Reading<'a> {
    ring: &'a Keyring,
    part: &'a Part<'a>,
    /// What its frames are sealed for, but for their number.
    place: String,
    /// The number of its last frame, and what that holds.
    last: (u64, Vec<u8>),
    index: Range<u64>,
}

/// The error that what is there is not what was put there.
pub(crate) fn damaged(why: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// `count` as an offset.
fn wide(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

/// Where the frame `number` starts in a file.
fn starts(number: u64) -> u64 {
    number
        .saturating_mul(wide(BLOCK))
        .saturating_add(wide(HEADER))
}

/// How many frames the file `name` has: one at least.
pub(crate) fn frames(name: &FileName) -> u64 {
    let blocks = name.len().saturating_sub(wide(HEADER));
    blocks.div_ceil(wide(BLOCK)).max(1)
}

/// The frame `number` of the file `name` in `folder`, read with `part` and
/// opened with `ring`: `None` when the file is not there.
pub(crate) fn frame(
    ring: &Keyring,
    (folder, name): (&str, &FileName),
    part: &Part<'_>,
    number: u64,
) -> io::Result<Option<Vec<u8>>> {
    let start = starts(number);
    let len = name.len().saturating_sub(start).min(wide(BLOCK));
    let Some(bytes) = part(start, len)? else {
        return Ok(None);
    };
    let sealed = car::block(&bytes).ok_or_else(|| damaged("a block is cut short"))?;
    let end = if number.saturating_add(1) == frames(name) {
        "/last"
    } else {
        ""
    };
    let place = format!("{folder}/{}/{number}{end}", name.id());
    ring.open(&place, sealed).map(Some).map_err(damaged)
}

impl<'a> Reading<'a> {
    /// The file `name` in `folder`, read with `part` and opened with `ring`:
    /// `None` when it is not there.
    pub(crate) fn open(
        ring: &'a Keyring,
        (folder, name): (&str, &FileName),
        part: &'a Part<'a>,
    ) -> io::Result<Option<Self>> {
        let number = frames(name).saturating_sub(1);
        let Some(frame) = frame(ring, (folder, name), part, number)? else {
            return Ok(None);
        };
        let trailer = frame
            .last_chunk::<TRAILER>()
            .ok_or_else(|| damaged("no trailer"))?;
        let packed = u128::from_le_bytes(*trailer);
        let start = u64::try_from(packed & u128::from(u64::MAX)).unwrap_or(u64::MAX);
        let end = u64::try_from(packed >> 64).unwrap_or(u64::MAX);
        Ok(Some(Self {
            ring,
            part,
            place: format!("{folder}/{}", name.id()),
            last: (number, frame),
            index: start..end,
        }))
    }

    /// How many bytes it holds before the index.
    pub(crate) const fn len(&self) -> u64 {
        self.index.start
    }

    /// Its index.
    pub(crate) fn index(&self) -> io::Result<Vec<u8>> {
        self.within(self.index.clone())
    }

    /// The bytes of `range` of what it holds before the index.
    pub(crate) fn read(&self, range: Range<u64>) -> io::Result<Vec<u8>> {
        if range.end > self.index.start {
            return Err(damaged("a part lies outside"));
        }
        self.within(range)
    }

    /// The bytes of `range` of its frames.
    fn within(&self, range: Range<u64>) -> io::Result<Vec<u8>> {
        if range.is_empty() {
            return Ok(Vec::new());
        }
        let frame = wide(FRAME);
        let first = range.start.div_euclid(frame);
        let past = range.end.div_ceil(frame);
        let (last, ref tail) = self.last;
        let sealed = first..past.min(last);
        let mut frames = Vec::new();
        if !sealed.is_empty() {
            let (from, to) = (starts(sealed.start), starts(sealed.end));
            let blocks = (self.part)(from, to.saturating_sub(from))?
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "it is gone"))?;
            for (number, bytes) in sealed.zip(blocks.chunks(BLOCK)) {
                let block = car::block(bytes).ok_or_else(|| damaged("a block is cut short"))?;
                let place = format!("{}/{number}", self.place);
                frames.extend(self.ring.open(&place, block).map_err(damaged)?);
            }
        }
        if (first..past).contains(&last) {
            frames.extend_from_slice(tail);
        }
        let before = first.min(last).saturating_mul(frame);
        let at = |offset: u64| usize::try_from(offset.saturating_sub(before)).ok();
        at(range.start)
            .zip(at(range.end))
            .and_then(|(start, end)| frames.get(start..end))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| damaged("a part is cut short"))
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::ops::Range;

    use oleaph_seal::Keyring;

    use super::{BLOCK, FRAME, File, HEADER, Reading, TRAILER, Writing, blurred};

    fn ring(digits: &str) -> Keyring {
        digits.repeat(32).parse().unwrap()
    }

    /// Bytes of which no two frames are alike.
    fn body(len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        blake3::Hasher::new().finalize_xof().fill(&mut bytes);
        bytes
    }

    fn file(body: &[u8], index: &[u8]) -> File {
        let mut writing = Writing::new("a/bundle").unwrap();
        for piece in body.chunks(300_000) {
            writing.push(&ring("01"), piece).unwrap();
        }
        assert_eq!(writing.len(), u64::try_from(body.len()).unwrap());
        writing.finish(&ring("01"), index).unwrap()
    }

    /// What `with` reads of `bytes`, as the file that `file` is.
    fn read<T>(
        (file, bytes): (&File, &[u8]),
        (folder, ring): (&str, &Keyring),
        with: impl FnOnce(Reading<'_>) -> io::Result<T>,
    ) -> io::Result<T> {
        let part = |start: u64, len: u64| {
            let start = usize::try_from(start).unwrap().min(bytes.len());
            let end = start.saturating_add(usize::try_from(len).unwrap());
            Ok(Some(bytes[start..end.min(bytes.len())].to_vec()))
        };
        with(Reading::open(ring, (folder, &file.name), &part)?.unwrap())
    }

    /// Some of the ranges of `len` bytes, around where frames start.
    fn ranges(len: usize) -> impl Iterator<Item = Range<usize>> {
        let starts = [0, 1, FRAME - 1, FRAME, FRAME + 1];
        let ranges = starts.map(|start| [start..start.saturating_add(1), start..FRAME, start..len]);
        let is_within = move |range: &Range<usize>| range.start <= range.end && range.end <= len;
        ranges.into_iter().flatten().filter(is_within)
    }

    /// Checks that `reading` holds what `body` does in `range`.
    fn holds(reading: &Reading<'_>, body: &[u8], range: Range<usize>) {
        let [start, end] = [range.start, range.end].map(|at| at.try_into().unwrap());
        assert_eq!(reading.read(start..end).unwrap(), body[range]);
    }

    #[test]
    fn any_part_of_a_file_is_read() {
        let ends = [
            0,
            1,
            FRAME - 17,
            FRAME - 16,
            FRAME - 3,
            FRAME,
            FRAME + 1,
            2 * FRAME + 5,
        ];
        for len in ends {
            let (body, index) = (body(len), b"index");
            let file = file(&body, index);
            assert!(file.name.names(&file.bytes));
            let ring = ring("01");
            read((&file, &file.bytes), ("a/bundle", &ring), |reading| {
                let whole = u64::try_from(len).unwrap();
                assert_eq!(reading.len(), whole);
                assert_eq!(reading.index()?, index);
                assert_eq!(reading.read(0..whole)?, body, "{len}");
                ranges(len).for_each(|range| holds(&reading, &body, range));
                let error = reading.read(0..whole + 1).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::InvalidData);
                Ok(())
            })
            .unwrap();
        }
    }

    #[test]
    fn a_file_opens_as_it_was_put_alone() {
        let file = file(&body(2 * FRAME), &[]);
        let ring = ring("01");
        let whole = u64::try_from(2 * FRAME).unwrap();
        let opens = |bytes: &[u8], at: (&str, &Keyring)| {
            read((&file, bytes), at, |reading| reading.read(0..whole)).is_ok()
        };
        let at = ("a/bundle", &ring);
        assert!(opens(&file.bytes, at));
        assert!(!opens(&file.bytes, ("a/page", &ring)));
        assert!(!opens(&file.bytes, ("a/bundle", &self::ring("02"))));
        assert!(!opens(&file.bytes[..file.bytes.len() - 1], at));
        for changed in [HEADER + BLOCK - 1, HEADER + 40, file.bytes.len() - 1] {
            let mut bytes = file.bytes.clone();
            bytes[changed] ^= 1;
            assert!(!opens(&bytes, at), "{changed}");
        }
        let mut swapped = file.bytes.clone();
        let (one, other) = swapped[HEADER..].split_at_mut(BLOCK);
        one.swap_with_slice(&mut other[..BLOCK]);
        assert!(!opens(&swapped, at));
    }

    #[test]
    fn a_frame_takes_all_that_fits() {
        let [full, more] = [0, 1].map(|more| file(&body(FRAME - TRAILER + more), &[]));
        assert_eq!(full.bytes.len(), HEADER + BLOCK);
        assert!(more.bytes.len() > full.bytes.len());
    }

    #[test]
    fn lengths_are_blurred() {
        let blurs = [
            (0, 0),
            (1, 1),
            (9, 10),
            (100, 104),
            (1000, 1024),
            (1025, 1088),
        ];
        for (len, to) in blurs {
            assert_eq!(blurred(len), to, "{len}");
            assert_eq!(blurred(to), to, "{len}");
        }
        assert_eq!(
            file(&body(9000), &[]).bytes.len(),
            file(&body(9100), &[]).bytes.len()
        );
    }
}
