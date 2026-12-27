//! The files a chunk, or a piece of one, lies in.
//!
//! ```text
//! <name>          the bytes of the chunk
//! <name>.<part>   "OLPC" version u16 flags u16 | share | crc32c u32
//! ```
//!
//! `<name>` is the chunk's, in hexadecimal, and `<part>` says which piece,
//! as in `4+2.5`. Of a chunk its hash tells whether the bytes are still
//! those that were written; what a piece says of its siblings, whose hashes
//! it carries, only the checksum does.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::str::FromStr;

use oleaph_client::{Chunk, ChunkName, Part, Share};
use oleaph_codec::Format;

/// What the file of a piece is.
const PIECE: Format = Format::new(*b"OLPC", 1);

/// What the system says of a file that the disk cannot read back: `EIO`.
#[cfg(not(windows))]
const UNREADABLE: i32 = 5;
/// What the system says of a file that the disk cannot read back:
/// `ERROR_CRC`.
#[cfg(windows)]
const UNREADABLE: i32 = 23;

/// The name of a file: what it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Filed {
    chunk: ChunkName,
    part: Part,
}

impl Filed {
    /// `part` of the chunk named `chunk`.
    pub(super) const fn new(chunk: ChunkName, part: Part) -> Self {
        Self { chunk, part }
    }

    /// `share`.
    pub(super) fn of(share: &Share) -> Self {
        Self::new(share.chunk(), share.part())
    }

    /// The chunk it is of.
    pub(super) const fn chunk(self) -> ChunkName {
        self.chunk
    }

    /// Which part of the chunk it is.
    pub(super) const fn part(self) -> Part {
        self.part
    }

    /// What the file at `path`, called so, holds.
    pub(super) fn read(self, path: &Path) -> io::Result<Read> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Read::Absent),
            Err(error) if error.raw_os_error() == Some(UNREADABLE) => return Ok(Read::Unread),
            Err(error) => return Err(error),
        };
        let share = match self.part {
            Part::Whole => Chunk::new(bytes).map(Share::Whole),
            Part::Piece(..) | _ => piece(&bytes),
        };
        Ok(share
            .filter(|share| Self::of(share) == self)
            .map_or(Read::Bad, Read::Good))
    }
}

impl fmt::Display for Filed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.chunk)?;
        match self.part {
            Part::Whole => Ok(()),
            part @ (Part::Piece(..) | _) => write!(f, ".{part}"),
        }
    }
}

/// The name of a file that holds nothing of a chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NotFiled;

/// Reads what `Display` writes, and nothing else.
impl FromStr for Filed {
    type Err = NotFiled;

    fn from_str(text: &str) -> Result<Self, NotFiled> {
        let (name, part) = match text.split_once('.') {
            None => (text, Part::Whole),
            Some((name, part)) => (name, part.parse().map_err(|_| NotFiled)?),
        };
        let filed = Self::new(name.parse().map_err(|_| NotFiled)?, part);
        (filed.to_string() == text).then_some(filed).ok_or(NotFiled)
    }
}

/// What a file holds.
pub(super) enum Read {
    /// There is no file.
    Absent,
    /// Something else than its name says.
    Bad,
    /// What the disk cannot read back, or not now.
    Unread,
    /// This.
    Good(Share),
}

/// The piece in a file of `bytes`, if they are those that were written.
fn piece(bytes: &[u8]) -> Option<Share> {
    let mut reader = PIECE.read(bytes).ok()?;
    let share = Share::decode(&mut reader).ok()?;
    reader.finish().ok()?;
    Some(share)
}

/// The bytes of the file that holds `share`.
pub(super) fn contents(share: &Share) -> io::Result<Vec<u8>> {
    if let Share::Whole(chunk) = share {
        return Ok(chunk.as_bytes().to_vec());
    }
    PIECE.write(Vec::new(), |out| {
        let mut body = Vec::new();
        share.encode(&mut body)?;
        out.write_all(&body)
    })
}

/// The files of chunks and pieces in `dir`: none, when it is not there.
pub(super) fn files_in(dir: &Path) -> io::Result<Vec<Filed>> {
    let files = match fs::read_dir(dir) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for file in files {
        let file = file?.file_name();
        found.extend(file.to_str().and_then(|name| name.parse::<Filed>().ok()));
    }
    Ok(found)
}
