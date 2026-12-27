//! What a node keeps of a chunk: all of it, or one of the pieces a [`Code`]
//! makes of it, any few of which make the chunk again.
//!
//! The name of a chunk is the hash of its bytes, so a piece cannot be
//! checked by it alone. Each piece carries the hashes of all the pieces made
//! with it: it is checked by its own, and it tells what another must hash
//! to. A chunk joined from pieces is checked by its name.
//!
//! ```text
//! part    = 0 | 1 data u8 spare u8 index u8
//! share   = 0 bytes(chunk)
//!         | 1 data u8 spare u8 index u8 name[32] len u32 hash[32]* bytes(piece)
//! sharing = 1 hold share | 2 affirm name part | 3 give name part
//!         | 4 any name | 5 prove name part leaf
//! shares  = count u8 share*
//! ```
//!
//! There are as many hashes as the code has pieces. What a leaf is, and the
//! proof of one, [`sample`](super::sample) says.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::{fmt, io};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_pieces::{Code, Index};

use super::sample::{Leaf, Proof, Root};
use super::{Chunk, ChunkName, MOST_CHUNK, put_chunk, put_name};

const WHOLE: u8 = 0;
const PIECE: u8 = 1;

const HOLD: u8 = 1;
const AFFIRM: u8 = 2;
const GIVE: u8 = 3;
const ANY: u8 = 4;
const PROVE: u8 = 5;

/// The BLAKE3 hash of a piece.
type Hash = [u8; 32];

/// Which part of a chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Part {
    /// All of it.
    Whole,
    /// The piece a code has at an index. The code cuts the chunk in two at
    /// least: a piece of any other is the chunk.
    Piece(Code, Index),
}

impl Part {
    /// What `code` has at `index`.
    #[must_use]
    pub const fn of(code: Code, index: Index) -> Self {
        if code.data() == 1 {
            Self::Whole
        } else {
            Self::Piece(code, index)
        }
    }

    /// Writes it as the module says.
    fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Whole => out.push(WHOLE),
            Self::Piece(code, index) => {
                out.extend_from_slice(&[PIECE, code.data(), code.spare(), index.get()]);
            }
        }
    }

    /// Reads what [`Part::encode`] wrote off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            WHOLE => Ok(Self::Whole),
            PIECE => {
                let (data, spare, index) = (reader.read()?, reader.read()?, reader.read()?);
                Self::piece(data, spare, index).ok_or(DecodeError::Invalid)
            }
            other => Err(DecodeError::Tag(other)),
        }
    }

    /// The piece at `index` of the code of `data` and `spare` pieces, if
    /// there is one, and it is not the chunk.
    fn piece(data: u8, spare: u8, index: u8) -> Option<Self> {
        let code = Code::new(data, spare).filter(|code| code.data() > 1)?;
        (index < code.pieces()).then_some(Self::Piece(code, Index::new(index)))
    }
}

/// `whole`, or the code and the index: `4+2.5`.
impl fmt::Display for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Whole => f.write_str("whole"),
            Self::Piece(code, index) => write!(f, "{code}.{}", index.get()),
        }
    }
}

/// Text that says no part of a chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a part of a chunk")]
#[non_exhaustive]
pub struct NotAPart;

/// Reads what `Display` writes, and nothing else.
impl FromStr for Part {
    type Err = NotAPart;

    fn from_str(text: &str) -> Result<Self, NotAPart> {
        let piece = || {
            let (code, index) = text.split_once('.')?;
            let (data, spare) = code.split_once('+')?;
            Self::piece(data.parse().ok()?, spare.parse().ok()?, index.parse().ok()?)
        };
        let part = if text == "whole" {
            Some(Self::Whole)
        } else {
            piece()
        };
        part.filter(|part| part.to_string() == text).ok_or(NotAPart)
    }
}

/// What the pieces a code makes of a chunk have in common.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Cut {
    code: Code,
    /// How many bytes the chunk has.
    len: u32,
    /// The hash of each piece, in order.
    hashes: Vec<Hash>,
}

/// One piece of a chunk, whose bytes hash to what it says.
#[derive(Clone, PartialEq, Eq)]
pub struct Piece {
    chunk: ChunkName,
    cut: Cut,
    index: Index,
    bytes: Vec<u8>,
}

impl Piece {
    /// Every piece `code` makes of `chunk`, in order.
    fn cut(chunk: &Chunk, code: Code) -> Vec<Self> {
        let pieces = code.split(chunk.as_bytes());
        let cut = Cut {
            code,
            // A chunk is no longer than `MOST_CHUNK`.
            len: u32::try_from(chunk.as_bytes().len()).unwrap_or(u32::MAX),
            hashes: pieces.iter().map(|piece| hash(piece)).collect(),
        };
        let name = chunk.name();
        code.indexes()
            .zip(pieces)
            .map(|(index, bytes)| Self {
                chunk: name,
                cut: cut.clone(),
                index,
                bytes,
            })
            .collect()
    }

    /// The hash that the piece at `index` of the same chunk and code has.
    fn sibling(&self, index: Index) -> Option<&[u8; 32]> {
        self.cut.hashes.get(usize::from(index.get()))
    }

    /// What `part` of the same chunk is known by, if it is the chunk or was
    /// cut with this one.
    fn root(&self, part: Part) -> Option<Root> {
        let len = usize::try_from(self.cut.len).ok()?;
        match part {
            Part::Whole => Some(Root::new(*self.chunk.as_bytes(), len)),
            Part::Piece(code, index) if code == self.cut.code => {
                Some(Root::new(*self.sibling(index)?, code.piece_len(len)))
            }
            Part::Piece(..) => None,
        }
    }

    /// Writes it as the module says, after its tag.
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let code = self.cut.code;
        out.extend_from_slice(&[code.data(), code.spare(), self.index.get()]);
        out.extend_from_slice(self.chunk.as_bytes());
        out.extend_from_slice(&self.cut.len.to_le_bytes());
        for hash in &self.cut.hashes {
            out.extend_from_slice(hash);
        }
        put_bytes(out, &self.bytes)
    }

    /// Reads what [`Piece::encode`] wrote, and checks it.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let (data, spare, index) = (reader.read()?, reader.read()?, reader.read()?);
        let Some(Part::Piece(code, index)) = Part::piece(data, spare, index) else {
            return Err(DecodeError::Invalid);
        };
        let chunk = ChunkName::decode(reader)?;
        let len: u32 = reader.read()?;
        let hashes = (0..code.pieces()).map(|_| reader.read());
        let hashes: Vec<Hash> = hashes.collect::<Result<_, _>>()?;
        let bytes = reader.bytes()?;
        let whole = usize::try_from(len).map_err(|_| DecodeError::Invalid)?;
        let piece = Self {
            chunk,
            cut: Cut { code, len, hashes },
            index,
            bytes: bytes.to_vec(),
        };
        let fits = (1..=MOST_CHUNK).contains(&whole) && bytes.len() == code.piece_len(whole);
        if fits && piece.sibling(index) == Some(&hash(bytes)) {
            Ok(piece)
        } else {
            Err(DecodeError::Invalid)
        }
    }
}

impl fmt::Debug for Piece {
    /// Of what it is and how long, not its bytes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Piece")
            .field("chunk", &self.chunk)
            .field(
                "part",
                &format_args!("{}", Part::of(self.cut.code, self.index)),
            )
            .field("len", &self.bytes.len())
            .finish()
    }
}

/// What a piece hashes to.
fn hash(piece: &[u8]) -> Hash {
    *blake3::hash(piece).as_bytes()
}

/// A part of a chunk, with its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Share {
    /// The chunk.
    Whole(Chunk),
    /// A piece of it.
    Piece(Piece),
}

impl Share {
    /// Each of `parts` of `chunk` in turn.
    #[must_use]
    pub fn of(chunk: &Chunk, parts: impl IntoIterator<Item = Part>) -> Vec<Self> {
        let mut cuts: BTreeMap<Code, Vec<Piece>> = BTreeMap::new();
        parts
            .into_iter()
            .filter_map(|part| match part {
                Part::Whole => Some(Self::Whole(chunk.clone())),
                Part::Piece(code, index) => cuts
                    .entry(code)
                    .or_insert_with(|| Piece::cut(chunk, code))
                    .get(usize::from(index.get()))
                    .cloned()
                    .map(Self::Piece),
            })
            .collect()
    }

    /// The name of the chunk it is of.
    #[must_use]
    pub fn chunk(&self) -> ChunkName {
        match self {
            Self::Whole(chunk) => chunk.name(),
            Self::Piece(piece) => piece.chunk,
        }
    }

    /// Which part it is.
    #[must_use]
    pub const fn part(&self) -> Part {
        match self {
            Self::Whole(_) => Part::Whole,
            Self::Piece(piece) => Part::of(piece.cut.code, piece.index),
        }
    }

    /// What shows that whoever gives it has this, by its leaf `leaf`: `None`
    /// when it has no such leaf.
    #[must_use]
    pub fn prove(&self, leaf: Leaf) -> Option<Proof> {
        let bytes = match self {
            Self::Whole(chunk) => chunk.as_bytes(),
            Self::Piece(piece) => &piece.bytes,
        };
        Proof::of(leaf, bytes)
    }

    /// What to ask one that is to have `part` of the same chunk, for it to
    /// show that it does, by the leaf that `draw`, which is any number as
    /// likely as another, picks: `None` where [`root`](Self::root) is.
    pub(crate) fn challenge(&self, part: Part, draw: u64) -> Option<Challenge> {
        let root = self.root(part)?;
        Some(Challenge {
            chunk: self.chunk(),
            part,
            leaf: root.pick(draw),
            root,
        })
    }

    /// What `part` of the same chunk is known by to one that has this, and
    /// trusts it: `None` for a piece of another code than this is of.
    fn root(&self, part: Part) -> Option<Root> {
        match (self, part) {
            (Self::Piece(piece), _) => piece.root(part),
            (Self::Whole(chunk), Part::Whole) => {
                Some(Root::new(*chunk.name().as_bytes(), chunk.as_bytes().len()))
            }
            (Self::Whole(chunk), Part::Piece(code, _)) => {
                Piece::cut(chunk, code).first()?.root(part)
            }
        }
    }

    /// Writes it as the module says.
    ///
    /// # Errors
    ///
    /// None there are: a share is shorter than what fits.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Whole(chunk) => put_chunk(out, WHOLE, chunk),
            Self::Piece(piece) => {
                out.push(PIECE);
                piece.encode(out)
            }
        }
    }

    /// Reads what [`Share::encode`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is something else, or a piece whose bytes are not those it
    /// says.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            WHOLE => Chunk::decode(reader).map(Self::Whole),
            PIECE => Piece::decode(reader).map(Self::Piece),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What one asks to be shown of a part that it does not have, and what it
/// knows the answer by.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Challenge {
    chunk: ChunkName,
    part: Part,
    leaf: Leaf,
    root: Root,
}

impl Challenge {
    /// The question.
    pub(crate) const fn question(&self) -> Sharing {
        Sharing::Prove(self.chunk, self.part, self.leaf)
    }

    /// Whether `proof` shows that whoever made it has the part.
    pub(crate) fn is_met_by(&self, proof: &Proof) -> bool {
        self.root.is_shown_by(self.leaf, proof)
    }
}

/// What is asked of a node about the parts of a chunk it keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sharing {
    /// To keep this. Answered with [`Reply::Held`](crate::Reply::Held) once
    /// it holds it durably.
    Hold(Share),
    /// To say that it keeps this part, once it read it whole, and to keep it
    /// as one held now: a [`Reply::Held`](crate::Reply::Held), or no
    /// [`Reply::Shares`](crate::Reply::Shares) when it has none, or a bad
    /// one.
    Affirm(ChunkName, Part),
    /// This part, if it keeps it or can cut it from the whole: a
    /// [`Reply::Shares`](crate::Reply::Shares) of it, or of none.
    Give(ChunkName, Part),
    /// Whatever it has of the chunk: a
    /// [`Reply::Shares`](crate::Reply::Shares) of the chunk, or else of
    /// every piece.
    Any(ChunkName),
    /// To show that it has this part, or the whole to cut it from, by a leaf
    /// of it that it cannot know before: a [`Reply::Proof`](crate::Reply::Proof),
    /// or no [`Reply::Shares`](crate::Reply::Shares) when it has none, or a
    /// bad one.
    Prove(ChunkName, Part, Leaf),
}

impl Sharing {
    /// Writes it as the module says.
    pub(in crate::remote) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Hold(share) => {
                out.push(HOLD);
                share.encode(out)?;
            }
            Self::Affirm(name, part) => {
                put_name(out, AFFIRM, *name);
                part.encode(out);
            }
            Self::Give(name, part) => {
                put_name(out, GIVE, *name);
                part.encode(out);
            }
            Self::Any(name) => put_name(out, ANY, *name),
            Self::Prove(name, part, leaf) => {
                put_name(out, PROVE, *name);
                part.encode(out);
                leaf.encode(out);
            }
        }
        Ok(())
    }

    /// Reads what [`Sharing::encode`] wrote off the front of `reader`.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            HOLD => Share::decode(reader).map(Self::Hold),
            AFFIRM => Ok(Self::Affirm(
                ChunkName::decode(reader)?,
                Part::decode(reader)?,
            )),
            GIVE => Ok(Self::Give(
                ChunkName::decode(reader)?,
                Part::decode(reader)?,
            )),
            ANY => ChunkName::decode(reader).map(Self::Any),
            PROVE => Ok(Self::Prove(
                ChunkName::decode(reader)?,
                Part::decode(reader)?,
                Leaf::decode(reader)?,
            )),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// What was got of a chunk, until it makes the chunk.
#[derive(Debug)]
pub(crate) struct Gathered {
    name: ChunkName,
    /// The pieces, by what those made at once have in common: only they go
    /// together.
    pieces: BTreeMap<Cut, BTreeMap<Index, Vec<u8>>>,
}

impl Gathered {
    /// Nothing yet of the chunk `name`.
    pub(crate) const fn new(name: ChunkName) -> Self {
        Self {
            name,
            pieces: BTreeMap::new(),
        }
    }

    /// The chunk it is of.
    pub(crate) const fn name(&self) -> ChunkName {
        self.name
    }

    /// How many more like `part` it takes to make the chunk, going by how
    /// many go together: one, when those that do turned out not to be of it.
    pub(crate) fn short(&self, part: Part) -> usize {
        let Part::Piece(code, _) = part else {
            return 1;
        };
        let of_code = self.pieces.iter().filter(|(cut, _)| cut.code == code);
        let most = of_code.map(|(_, together)| together.len()).max();
        usize::from(code.data())
            .saturating_sub(most.unwrap_or(0))
            .max(1)
    }

    /// Whether it has a piece that `share` goes with, so that whoever trusts
    /// that one can trust `share`, or `share` is the chunk.
    pub(crate) fn vouches(&self, share: &Share) -> bool {
        match share {
            Share::Whole(chunk) => chunk.name() == self.name,
            Share::Piece(piece) => piece.chunk == self.name && self.pieces.contains_key(&piece.cut),
        }
    }

    /// Adds `share`: the chunk, if that makes it. What is of another chunk
    /// counts for nothing.
    pub(crate) fn add(&mut self, share: Share) -> Option<Chunk> {
        let piece = match share {
            Share::Whole(chunk) => return Some(chunk).filter(|chunk| chunk.name() == self.name),
            Share::Piece(piece) if piece.chunk == self.name => piece,
            Share::Piece(_) => return None,
        };
        let cut = piece.cut;
        let together = self.pieces.entry(cut.clone()).or_default();
        drop(together.insert(piece.index, piece.bytes));
        if together.len() < usize::from(cut.code.data()) {
            return None;
        }
        let held: Vec<(Index, &[u8])> = together
            .iter()
            .map(|(index, bytes)| (*index, bytes.as_slice()))
            .collect();
        let joined = cut.code.join(&held, usize::try_from(cut.len).ok()?)?;
        Chunk::new(joined).filter(|chunk| chunk.name() == self.name)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use oleaph_pieces::{Code, Index};
    use proptest::prelude::*;

    use super::{Gathered, NotAPart, Part, Share, Sharing};
    use crate::remote::{Chunk, ChunkName};

    fn code(data: u8, spare: u8) -> Code {
        Code::new(data, spare).unwrap()
    }

    fn parts(code: Code) -> impl Iterator<Item = Part> {
        code.indexes().map(move |index| Part::of(code, index))
    }

    fn chunk(byte: u8) -> Chunk {
        Chunk::new((0..=byte).collect()).unwrap()
    }

    fn encoded(share: &Share) -> Vec<u8> {
        let mut out = Vec::new();
        share.encode(&mut out).unwrap();
        out
    }

    fn decoded(bytes: &[u8]) -> Result<Share, DecodeError> {
        let mut reader = Reader::new(bytes);
        let share = Share::decode(&mut reader)?;
        reader.finish().map(|()| share)
    }

    #[test]
    fn a_part_reads_as_it_is_written() {
        let fifth = Part::of(code(4, 2), Index::new(5));
        assert_eq!(fifth.to_string(), "4+2.5");
        assert_eq!("4+2.5".parse(), Ok(fifth));
        assert_eq!("whole".parse(), Ok(Part::Whole));
        assert_eq!(Part::of(code(1, 2), Index::new(2)), Part::Whole, "a copy");
        for bad in ["", "4+2", "4+2.6", "1+2.0", "04+2.5", "4+2.5.1", "250+9.0"] {
            assert_eq!(bad.parse::<Part>(), Err(NotAPart), "{bad}");
        }
    }

    #[test]
    fn any_pieces_enough_make_the_chunk() {
        let wanted = chunk(200);
        let shares = Share::of(&wanted, parts(code(4, 2)));
        assert_eq!(shares.len(), 6);
        for skipped in 0..5 {
            let mut gathered = Gathered::new(wanted.name());
            let mut kept = shares.iter().skip(skipped).take(1);
            let twice = kept.next().unwrap();
            assert_eq!(gathered.add(twice.clone()), None);
            assert_eq!(gathered.add(twice.clone()), None, "the same one");
            let others = shares.iter().filter(|share| *share != twice);
            let made: Vec<_> = others.map(|share| gathered.add(share.clone())).collect();
            assert_eq!(made.iter().flatten().count(), 3, "from the fourth on");
            assert_eq!(made.get(2), Some(&Some(wanted.clone())));
        }
    }

    #[test]
    fn what_is_missing_goes_by_the_pieces_that_go_together() {
        let wanted = chunk(200);
        let part = Part::of(code(4, 2), Index::new(0));
        let mut gathered = Gathered::new(wanted.name());
        assert_eq!(gathered.short(Part::Whole), 1);
        let shares = Share::of(&wanted, parts(code(4, 2)));
        let short: Vec<usize> = shares
            .into_iter()
            .take(3)
            .map(|share| {
                let short = gathered.short(part);
                drop(gathered.add(share));
                short
            })
            .collect();
        assert_eq!(short, [4, 3, 2]);
        let other = Part::of(code(6, 3), Index::new(0));
        assert_eq!(gathered.short(other), 6, "of another code");
    }

    #[test]
    fn what_is_of_another_chunk_or_code_does_not_go_together() {
        let wanted = chunk(200);
        let [four, six] = [code(4, 2), code(6, 3)].map(|code| Share::of(&wanted, parts(code)));
        let other = Share::of(&chunk(99), parts(code(4, 2)));
        let mut gathered = Gathered::new(wanted.name());
        for share in &other {
            assert_eq!(gathered.add(share.clone()), None);
        }
        let part = Part::of(code(4, 2), Index::new(0));
        assert_eq!(gathered.short(part), 4, "none is of the chunk");
        for share in four.iter().take(3).chain(&other).chain(six.iter().take(5)) {
            assert_eq!(gathered.add(share.clone()), None);
        }
        assert_eq!(gathered.add(Share::Whole(chunk(99))), None);
        let whole = Share::Whole(wanted.clone());
        assert_eq!(gathered.add(whole), Some(wanted));
    }

    #[test]
    fn a_piece_vouches_for_those_cut_with_it() {
        let wanted = chunk(200);
        let [four, six] = [code(4, 2), code(6, 3)].map(|code| Share::of(&wanted, parts(code)));
        let other = Share::of(&chunk(99), parts(code(4, 2)));
        let mut gathered = Gathered::new(wanted.name());
        let vouched = |by: &Gathered, shares: &[Share]| {
            shares.iter().filter(|share| by.vouches(share)).count()
        };
        assert_eq!(vouched(&gathered, &four), 0);
        assert_eq!(gathered.add(four[0].clone()), None);
        let counts = [&four, &six, &other].map(|shares| vouched(&gathered, shares));
        assert_eq!(counts, [6, 0, 0]);
        let wholes = [wanted, chunk(99)].map(|chunk| gathered.vouches(&Share::Whole(chunk)));
        assert_eq!(wholes, [true, false], "a chunk by its name");
    }

    #[test]
    fn what_one_has_tells_whether_another_has_its_part() {
        let wanted = chunk(200);
        let whole = Share::Whole(wanted.clone());
        let [four, six] = [code(4, 2), code(6, 3)].map(|code| Share::of(&wanted, parts(code)));
        // Whether what `theirs` shows of itself meets what `own` asks of it.
        let shows = |own: &Share, theirs: &Share| {
            let challenge = own.challenge(theirs.part(), 0)?;
            let Sharing::Prove(name, part, leaf) = challenge.question() else {
                return None;
            };
            assert_eq!((name, part), (own.chunk(), theirs.part()));
            Some(challenge.is_met_by(&theirs.prove(leaf)?))
        };
        for theirs in four.iter().chain([&whole]) {
            for own in [&whole, &four[0], &four[5]] {
                assert_eq!(shows(own, theirs), Some(true), "{own:?} of {theirs:?}");
            }
        }
        assert_eq!(shows(&four[0], &six[0]), None, "of another code");
        assert_eq!(shows(&whole, &six[0]), Some(true));
        let other = Share::of(&chunk(99), parts(code(4, 2)));
        assert_eq!(shows(&four[0], &other[1]), Some(false), "of another chunk");
        let challenge = four[0].challenge(four[1].part(), 0).unwrap();
        let next = four[2].prove(challenge.leaf).unwrap();
        assert!(!challenge.is_met_by(&next), "of the piece beside it");
    }

    #[test]
    fn a_piece_is_checked_as_it_is_read() {
        let wanted = chunk(200);
        let share = Share::of(&wanted, parts(code(4, 2))).swap_remove(1);
        assert_eq!(
            (share.chunk(), share.part().to_string().as_str()),
            (wanted.name(), "4+2.1")
        );
        let Share::Piece(piece) = &share else {
            panic!("a piece: {share:?}");
        };
        assert_eq!(piece.sibling(Index::new(6)), None);
        assert!(piece.sibling(Index::new(5)).is_some());
        let debug = format!("{piece:?}");
        assert!(debug.ends_with("part: 4+2.1, len: 51 }"), "{debug}");
        let bytes = encoded(&share);
        assert_eq!(decoded(&bytes), Ok(share));
        // Its tag and code, the chunk's name, and then its length.
        let len = 4 + 32;
        for (at, why) in [
            (3, "another index"),
            (len, "another length"),
            (len + 4 + 32, "its hash"),
            (bytes.len() - 1, "its bytes"),
        ] {
            let mut bad = bytes.clone();
            bad[at] ^= 0x10;
            assert_eq!(decoded(&bad), Err(DecodeError::Invalid), "{why}");
        }
        let mut too_long = bytes;
        too_long[len..len + 4].copy_from_slice(&(1_u32 << 21).to_le_bytes());
        assert_eq!(decoded(&too_long), Err(DecodeError::Invalid));
    }

    proptest! {
        #[test]
        fn shares_and_what_is_asked_of_them_roundtrip(
            bytes in prop::collection::vec(any::<u8>(), 1..300),
            data in 1_u8..9, spare in 0_u8..5, at in any::<prop::sample::Index>(),
            draw in any::<u64>(),
        ) {
            let chunk = Chunk::new(bytes).unwrap();
            let shares = Share::of(&chunk, parts(code(data, spare)));
            let mut out = Vec::new();
            shares.iter().try_for_each(|share| share.encode(&mut out)).unwrap();
            let mut reader = Reader::new(&out);
            for share in &shares {
                let read = Share::decode(&mut reader);
                prop_assert_eq!(read.as_ref(), Ok(share));
            }
            reader.finish().unwrap();
            let share = at.get(&shares).clone();
            let (name, part): (ChunkName, Part) = (chunk.name(), share.part());
            let leaf = share.root(part).unwrap().pick(draw);
            for sharing in [
                Sharing::Hold(share),
                Sharing::Affirm(name, part),
                Sharing::Give(name, part),
                Sharing::Any(name),
                Sharing::Prove(name, part, leaf),
            ] {
                let mut wire = Vec::new();
                sharing.encode(&mut wire).unwrap();
                let mut asked = Reader::new(&wire);
                prop_assert_eq!(Sharing::decode(&mut asked), Ok(sharing));
                asked.finish().unwrap();
            }
        }
    }
}
