//! A request's body, opened a piece at a time as it arrives: checked
//! against the hash it was signed with, or taken out of the `aws-chunked`
//! chunks it comes in.

use sha2::{Digest as _, Sha256};

use crate::s3::fault::Fault;

/// The longest line that starts an `aws-chunked` chunk: its size in
/// hexadecimal, and any extensions.
const MOST_LINE: usize = 4 << 10;

/// The end of a line.
const CRLF: &[u8] = b"\r\n";

/// A body being opened, as its payload says.
#[derive(Debug, Clone)]
pub(crate) enum Opening {
    /// Its bytes as sent, which must hash to `hash` in the end.
    Hashed {
        /// The SHA-256 it was signed with.
        hash: Vec<u8>,
        /// The SHA-256 of what came so far.
        hashing: Sha256,
    },
    /// Its bytes as sent.
    Unsigned,
    /// Its bytes taken out of the `aws-chunked` chunks they come in.
    Chunked(Unchunking),
}

impl Opening {
    /// What of the body `sent`, the next bytes that came, holds.
    pub(crate) fn take(&mut self, sent: &[u8]) -> Result<Vec<u8>, Fault> {
        match self {
            Self::Hashed { hashing, .. } => {
                hashing.update(sent);
                Ok(sent.to_vec())
            }
            Self::Unsigned => Ok(sent.to_vec()),
            Self::Chunked(unchunking) => unchunking.take(sent),
        }
    }

    /// Checks that the body came whole: that it hashes as signed, or that
    /// its last chunk came.
    pub(crate) fn finish(self) -> Result<(), Fault> {
        match self {
            Self::Hashed { hash, hashing } => {
                if hashing.finalize().as_slice() == hash.as_slice() {
                    Ok(())
                } else {
                    Err(Fault::ContentMismatch)
                }
            }
            Self::Unsigned => Ok(()),
            Self::Chunked(unchunking) => match unchunking.next {
                Next::Ended => Ok(()),
                Next::Line | Next::Data(_) | Next::Crlf => Err(Fault::InvalidArgument),
            },
        }
    }
}

/// Where an `aws-chunked` body stands: what comes next, and the start of
/// a line or of a chunk's end that has not come whole.
#[derive(Debug, Clone, Default)]
pub(crate) struct Unchunking {
    next: Next,
    partial: Vec<u8>,
}

/// What comes next in an `aws-chunked` body.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Next {
    /// The line that starts a chunk.
    #[default]
    Line,
    /// So many more bytes of a chunk.
    Data(usize),
    /// The line end after a chunk.
    Crlf,
    /// Nothing that is the body: the last chunk came, and only trailing
    /// headers follow.
    Ended,
}

impl Unchunking {
    /// The bytes of the chunks `sent` holds.
    fn take(&mut self, sent: &[u8]) -> Result<Vec<u8>, Fault> {
        let joined;
        let mut rest = if self.partial.is_empty() {
            sent
        } else {
            joined = [std::mem::take(&mut self.partial).as_slice(), sent].concat();
            joined.as_slice()
        };
        let mut out = Vec::new();
        while let Some(used) = self.step(rest, &mut out)? {
            rest = rest.get(used..).unwrap_or_default();
        }
        Ok(out)
    }

    /// Takes what comes next from the start of `rest`, the body of its
    /// chunks into `out`: how many bytes of `rest` it used, or `None` when
    /// it waits for more.
    fn step(&mut self, rest: &[u8], out: &mut Vec<u8>) -> Result<Option<usize>, Fault> {
        match self.next {
            Next::Ended => Ok(None),
            Next::Line => self.line(rest),
            Next::Data(left) => Ok(self.data(left, rest, out)),
            Next::Crlf => self.crlf(rest),
        }
    }

    /// The line that starts a chunk, at the start of `rest`.
    fn line(&mut self, rest: &[u8]) -> Result<Option<usize>, Fault> {
        let Some(end) = rest.windows(2).position(|pair| pair == CRLF) else {
            return self.keep(rest, MOST_LINE);
        };
        let line = rest.get(..end).ok_or(Fault::InvalidArgument)?;
        self.next = match size(line)? {
            0 => Next::Ended,
            size => Next::Data(size),
        };
        Ok(Some(end.saturating_add(CRLF.len())))
    }

    /// Up to `left` bytes of a chunk, from the start of `rest`.
    fn data(&mut self, left: usize, rest: &[u8], out: &mut Vec<u8>) -> Option<usize> {
        if rest.is_empty() {
            return None;
        }
        let (taken, _) = rest.split_at(left.min(rest.len()));
        out.extend_from_slice(taken);
        self.next = match left.saturating_sub(taken.len()) {
            0 => Next::Crlf,
            more => Next::Data(more),
        };
        Some(taken.len())
    }

    /// The line end after a chunk, at the start of `rest`.
    fn crlf(&mut self, rest: &[u8]) -> Result<Option<usize>, Fault> {
        let Some(end) = rest.get(..CRLF.len()) else {
            return self.keep(rest, CRLF.len());
        };
        if end != CRLF {
            return Err(Fault::InvalidArgument);
        }
        self.next = Next::Line;
        Ok(Some(CRLF.len()))
    }

    /// Keeps `rest`, the start of what comes next, until the rest of it
    /// comes: at most `most` bytes. It waits for more.
    fn keep(&mut self, rest: &[u8], most: usize) -> Result<Option<usize>, Fault> {
        if rest.len() > most {
            return Err(Fault::InvalidArgument);
        }
        self.partial = rest.to_vec();
        Ok(None)
    }
}

/// The size a chunk's first line gives, in hexadecimal before any
/// extensions.
fn size(line: &[u8]) -> Result<usize, Fault> {
    let line = std::str::from_utf8(line).map_err(|_| Fault::InvalidArgument)?;
    let size = line.split(';').next().unwrap_or_default().trim();
    usize::from_str_radix(size, 16).map_err(|_| Fault::InvalidArgument)
}
