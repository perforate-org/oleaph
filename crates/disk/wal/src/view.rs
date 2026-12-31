//! Reading many records in a row, while the log goes on.

use std::fs::File;
use std::vec;

use crate::At;
use crate::bytes::len_u64;
use crate::error::Result;
use crate::frame::HEADER_LEN;
use crate::lsn::Lsn;
use crate::seal::Sealing;
use crate::segment::Segment;

/// How much of a file is read at once, unless a record is longer.
const AT_ONCE: usize = 1 << 18;

/// The records a log held when it was asked for this ([`Wal::view`](crate::Wal::view)),
/// to read apart from it: it neither holds the log up nor waits for it.
///
/// What the log purges since is gone from the view too. Reading that fails with
/// [`NotFound`](std::io::ErrorKind::NotFound).
#[derive(Debug, Clone)]
pub struct View {
    /// Oldest first.
    segments: Vec<Segment>,
    /// The first record it does not hold.
    end: Lsn,
}

impl View {
    pub(crate) const fn new(segments: Vec<Segment>, end: Lsn) -> Self {
        Self { segments, end }
    }

    /// Its records from `lsn` on, in order; from the first on when that comes
    /// later. The checksum of each is checked, as
    /// [`Wal::read`](crate::Wal::read) does.
    #[must_use]
    pub fn records(mut self, lsn: Lsn) -> Records {
        let later = self.segments.partition_point(|of| of.first() <= lsn);
        drop(self.segments.drain(..later.saturating_sub(1)));
        Records {
            segments: self.segments.into_iter(),
            reading: None,
            from: lsn,
            end: self.end,
        }
    }
}

/// The records of a [`View`] in a row, each with its payload.
///
/// It is not to be asked for more once it failed.
#[derive(Debug)]
pub struct Records {
    segments: vec::IntoIter<Segment>,
    reading: Option<Reading>,
    /// The next one wanted: those before it are passed over.
    from: Lsn,
    end: Lsn,
}

/// A segment part way read.
#[derive(Debug)]
struct Reading {
    segment: Segment,
    sealing: Sealing,
    /// The next record, and where its frame starts.
    next: (Lsn, u64),
    window: Window,
}

impl Reading {
    /// `segment`, from the last mark before `lsn` on.
    fn of(segment: Segment, lsn: Lsn) -> Result<Self> {
        let (file, sealing, next) = segment.open_before(lsn)?;
        let window = Window::of(file);
        Ok(Self {
            segment,
            sealing,
            next,
            window,
        })
    }

    /// The next record's payload, or `None` when it is before `from`.
    fn read(&mut self, from: Lsn) -> Result<Option<Vec<u8>>> {
        let (lsn, at) = self.next;
        let head = self.window.look(at, HEADER_LEN)?;
        let len = self.segment.frame_len(head.first_chunk(), self.next)?;
        let payload = if lsn < from {
            None
        } else {
            let whole = self.window.look(at, len)?;
            Some(self.segment.payload(whole, lsn, at, self.sealing)?)
        };
        self.window.pass(len);
        self.next = (lsn.next(), at.saturating_add(len_u64(len)));
        Ok(payload)
    }
}

/// What a file holds from some place on.
#[derive(Debug)]
struct Window {
    file: File,
    /// Of it, `passed` bytes were looked at.
    held: Vec<u8>,
    passed: usize,
}

impl Window {
    const fn of(file: File) -> Self {
        Self {
            file,
            held: Vec::new(),
            passed: 0,
        }
    }

    /// The `count` bytes from `at` on, which is how far it passed: fewer where
    /// the file ends.
    fn look(&mut self, at: u64, count: usize) -> Result<&[u8]> {
        if self.held.len() < self.passed.saturating_add(count) {
            self.held.resize(count.max(AT_ONCE), 0);
            let mut read = 0;
            while let Some(rest) = self.held.get_mut(read..).filter(|rest| !rest.is_empty()) {
                let more = self.file.read_at(rest, at.saturating_add(len_u64(read)))?;
                if more == 0 {
                    break;
                }
                read = read.saturating_add(more);
            }
            self.held.truncate(read);
            self.passed = 0;
        }
        let ahead = self.held.get(self.passed..).unwrap_or_default();
        Ok(ahead.get(..count).unwrap_or(ahead))
    }

    const fn pass(&mut self, count: usize) {
        self.passed = self.passed.saturating_add(count);
    }
}

impl Records {
    fn read(&mut self) -> Result<Option<(Lsn, Vec<u8>)>> {
        loop {
            let ends = self.segments.as_slice().first();
            let ends = ends.map_or(self.end, Segment::first);
            if let Some(reading) = &mut self.reading {
                while reading.next.0 < ends {
                    let lsn = reading.next.0;
                    if let Some(payload) = reading.read(self.from)? {
                        return Ok(Some((lsn, payload)));
                    }
                }
            }
            let Some(segment) = self.segments.next() else {
                return Ok(None);
            };
            self.reading = Some(Reading::of(segment, self.from)?);
        }
    }
}

impl Iterator for Records {
    type Item = Result<(Lsn, Vec<u8>)>;

    fn next(&mut self) -> Option<Self::Item> {
        self.read().transpose()
    }
}
