//! Reads logs on from where a reader left off.

use std::fs::File;
use std::io::{self, BufReader, ErrorKind};
use std::ops::ControlFlow;
use std::path::Path;

use oleaph_codec::{DecodeError, Reader};

use crate::block::{Placed, blocks_from};
use crate::files::files;
use crate::{Entry, Found};

/// How far one read the logs of an owner on a node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Position {
    /// When the file was begun that it is in.
    begun: u64,
    /// Where the next block begins there.
    at: u64,
    /// How many entries of that block were read already.
    read: u32,
}

impl Position {
    /// Before anything that is there.
    pub const START: Self = Self {
        begun: 0,
        at: 0,
        read: 0,
    };

    /// Appends `begun u64 | at u64 | read u32` to `out`, for
    /// [`Position::decode`].
    pub fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.begun.to_le_bytes());
        out.extend_from_slice(&self.at.to_le_bytes());
        out.extend_from_slice(&self.read.to_le_bytes());
    }

    /// Reads what [`Position::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it wrote something else.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            begun: reader.read()?,
            at: reader.read()?,
            read: reader.read()?,
        })
    }
}

/// What was written after a [`Position`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Later {
    found: Found,
    position: Position,
}

impl Later {
    /// What was `found`, up to `position`.
    #[must_use]
    pub const fn new(found: Found, position: Position) -> Self {
        Self { found, position }
    }

    /// What it was, and where it ends.
    #[must_use]
    pub fn into_parts(self) -> (Found, Position) {
        (self.found, self.position)
    }

    /// Goes on over `block`, which has `entries`, as far as they fit into the
    /// bytes that are `left`: it breaks off before one that does not.
    fn take(&mut self, block: &Placed, entries: Vec<Entry>, left: &mut u64) -> ControlFlow<()> {
        let read = usize::try_from(self.position.read).unwrap_or(usize::MAX);
        for entry in entries.into_iter().skip(read) {
            if entry.size() > *left && !self.found.entries().is_empty() {
                return ControlFlow::Break(());
            }
            *left = left.saturating_sub(entry.size());
            self.found.push(entry);
            self.position.read = self.position.read.saturating_add(1);
        }
        self.found.lose(block.summary().dropped());
        self.position.at = block.end();
        self.position.read = 0;
        ControlFlow::Continue(())
    }

    /// Appends the [`Position`] and what was found to `out`, for
    /// [`Later::decode`].
    ///
    /// # Errors
    ///
    /// When there is too much to encode.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.position.encode(out);
        self.found.encode(out)
    }

    /// Reads what [`Later::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it wrote something else.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let position = Position::decode(reader)?;
        Found::decode(reader).map(|found| Self { found, position })
    }
}

/// What lies in `folder` after `position`: about `bytes` of it at most, but one
/// entry at least, if there is one.
pub(crate) fn after(folder: &Path, position: Position, bytes: u64) -> io::Result<Later> {
    let mut later = Later::new(Found::default(), position);
    let mut left = bytes;
    // A file that is there with a later one is whole: they are listed first.
    let mut files: Vec<_> = files(folder)?.into_iter().collect();
    files.retain(|(name, _)| name.begun() >= position.begun);
    files.sort_unstable_by_key(|(name, _)| name.begun());
    for (name, path) in files {
        if name.begun() > later.position.begun {
            later.position = Position {
                begun: name.begun(),
                ..Position::START
            };
        }
        // It may have been removed since, as too old.
        let Some(file) = opened(&path)? else { continue };
        let mut file = BufReader::new(file);
        for block in blocks_from(&mut file, later.position.at)? {
            let entries = block.entries(&mut file)?;
            if later.take(&block, entries, &mut left).is_break() {
                return Ok(later);
            }
        }
    }
    Ok(later)
}

/// The file at `path`, if there is one.
fn opened(path: &Path) -> io::Result<Option<File>> {
    match File::open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        file => file.map(Some),
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::io::Write as _;
    use std::path::Path;

    use oleaph_codec::Reader;

    use super::{Later, Position, after, files, opened};
    use crate::block::Filling;
    use crate::entry::tests::said;
    use crate::files::Shelves;
    use crate::limits::tests::SMALL;
    use crate::{Level, Limits, Moment, Owner, Place};

    const HOUR: u64 = 3_600_000;

    fn owner() -> Owner {
        Owner::new(Place::Space(1), "shop").unwrap()
    }

    /// Writes a block of calls that began at `millis`, before which one was
    /// lost.
    fn write(shelves: &mut Shelves, now: u64, millis: &[u64]) {
        let mut filling = Filling::default();
        for at in millis {
            filling.push(&said(*at, &[(Level::Info, "x")])).unwrap();
        }
        let at = Moment::from_millis(millis[0]);
        let block = filling.sealed(1, at).unwrap();
        let now = Moment::from_millis(now);
        shelves.append(&owner(), (at, now), &block).unwrap();
    }

    fn read(dir: &Path, from: Position, bytes: u64) -> (Vec<u64>, u64, Position) {
        let later = after(&owner().folder(dir), from, bytes).unwrap();
        let (found, position) = later.into_parts();
        let entries = found.entries().iter();
        let millis = entries.map(|entry| entry.at().millis()).collect();
        (millis, found.dropped(), position)
    }

    /// Someone who reads on, so many bytes at once.
    struct Reading {
        bytes: u64,
        position: Position,
        all: Vec<u64>,
        lost: u64,
    }

    impl Reading {
        /// Reads all that is there now.
        fn go_on(&mut self, dir: &Path) {
            let mut rounds = 0..99;
            while self.once(dir) {
                assert!(rounds.next().is_some(), "it reads the same again");
            }
        }

        /// Reads once, and tells whether there was more.
        fn once(&mut self, dir: &Path) -> bool {
            let (millis, dropped, next) = read(dir, self.position, self.bytes);
            assert!(self.bytes > 0 || millis.len() < 2, "one at once");
            self.lost = self.lost.saturating_add(dropped);
            let more = next != self.position;
            assert!(more || millis.is_empty());
            self.position = next;
            self.all.extend(millis);
            more
        }
    }

    #[test]
    fn one_who_goes_on_reads_all_once_as_it_was_written() {
        for bytes in [0, 100, 200, 1 << 20] {
            let dir = tempfile::tempdir().unwrap();
            let open = |limits| Shelves::open(dir.path().to_owned(), limits).unwrap();
            let mut shelves = open(Limits::default());
            write(&mut shelves, 3, &[1, 2, 3]);
            write(&mut shelves, 4, &[4]);
            let mut reading = Reading {
                bytes,
                position: Position::START,
                all: Vec::new(),
                lost: 0,
            };
            reading.go_on(dir.path());
            assert_eq!(reading.all, [1, 2, 3, 4], "{bytes}");
            // Behind what was read, in a new hour, late for the one before,
            // and by the next process.
            write(&mut shelves, 5, &[5]);
            write(&mut shelves, HOUR, &[HOUR]);
            write(&mut shelves, HOUR, &[6, 7]);
            reading.go_on(dir.path());
            assert_eq!(reading.all, [1, 2, 3, 4, 5, HOUR, 6, 7], "{bytes}");
            let mut next = open(SMALL);
            write(&mut next, HOUR, &[8]);
            write(&mut next, HOUR, &[9]);
            reading.go_on(dir.path());
            assert_eq!(reading.all[8..], [8, 9], "{bytes}");
            assert_eq!(reading.lost, 7);
        }
    }

    #[test]
    fn as_much_is_read_at_once_as_fits_to_the_byte() {
        let dir = tempfile::tempdir().unwrap();
        let mut shelves = Shelves::open(dir.path().to_owned(), Limits::default()).unwrap();
        write(&mut shelves, 3, &[1, 2, 3]);
        let two = said(1, &[(Level::Info, "x")]).size() * 2;
        for (bytes, expected) in [(two - 1, vec![1]), (two, vec![1, 2])] {
            assert_eq!(read(dir.path(), Position::START, bytes).0, expected);
        }
    }

    #[test]
    fn a_file_that_is_gone_is_passed_over_and_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        assert!(opened(&path).unwrap().is_none());
        fs::write(&path, "").unwrap();
        assert!(opened(&path).unwrap().is_some());
        // No name has a NUL, which no system takes for a file that is gone.
        assert!(opened(&dir.path().join("a\0b")).is_err());
    }

    #[test]
    fn what_is_torn_is_read_once_it_is_whole_or_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let mut shelves = Shelves::open(dir.path().to_owned(), Limits::default()).unwrap();
        write(&mut shelves, 1, &[1]);
        let (_, _, position) = read(dir.path(), Position::START, 1000);
        write(&mut shelves, 1, &[2]);
        let path = files(&owner().folder(dir.path())).unwrap();
        let path = path.into_values().next().unwrap();
        let whole = fs::read(&path).unwrap();
        fs::write(&path, &whole[..whole.len() - 1]).unwrap();
        assert_eq!(read(dir.path(), position, 1000), (vec![], 0, position));
        let last = &whole[whole.len() - 1..];
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(last).unwrap();
        assert_eq!(read(dir.path(), position, 1000).0, [2]);
        fs::write(&path, &whole[..whole.len() - 1]).unwrap();
        let mut next = Shelves::open(dir.path().to_owned(), Limits::default()).unwrap();
        write(&mut next, 1, &[3]);
        assert_eq!(read(dir.path(), position, 1000).0, [3]);
    }

    #[test]
    fn one_whose_file_is_gone_goes_on_with_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let mut shelves = Shelves::open(dir.path().to_owned(), Limits::default()).unwrap();
        write(&mut shelves, 1, &[1]);
        let (_, _, position) = read(dir.path(), Position::START, 1000);
        shelves.forget(&owner()).unwrap();
        assert_eq!(read(dir.path(), position, 1000), (vec![], 0, position));
        write(&mut shelves, 2, &[2]);
        assert_eq!(read(dir.path(), position, 1000).0, [2]);
    }

    #[test]
    fn a_position_and_what_was_later_read_as_they_were_written() {
        let position = Position {
            begun: 1,
            at: 2,
            read: 3,
        };
        let later = Later::new(vec![said(5, &[])].into(), position);
        let mut out = Vec::new();
        later.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        assert_eq!(Later::decode(&mut reader), Ok(later));
        assert!(reader.finish().is_ok());
    }
}
