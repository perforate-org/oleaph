//! The parts that the body of an app goes in, each named by its digest.
//!
//! Apps built with one SDK carry the same engines byte for byte: that of
//! their language, and that of queries. A body is therefore cut where the
//! large sections of its modules start and end, so that an engine makes
//! the same parts in whichever app it lies. Who holds the parts keeps each
//! once, and is sent none that it holds. What names a version is still the
//! digest of its whole body: no engine is ever put in place of another.
//!
//! A part goes, and is kept, [`Packed`]: an app's code and what its memory
//! holds pack to less than a third. One that changed since the version
//! before is packed over the part it replaces, which it mostly repeats: to
//! a tenth. Who has the parts holds that one too, then, and it is packed
//! over none, so two unpack any ([`Backed`]).

use std::fmt;
use std::io::{self, Read as _};
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::Arc;

use brotli::enc::{BrotliCompressCustomIoCustomDict, BrotliEncoderParams, StandardAlloc};
use brotli::{Decompressor, IoReaderWrapper, IoWriterWrapper};
use oleaph_codec::Reader;

mod backed;
mod manifest;
mod sizes;

pub use backed::Backed;
pub use manifest::{Lacked, Manifest, Unmade};
pub use sizes::{BadSizes, Exceeds, Measure, Sizes};

use crate::command::body::Digest;

/// The least a section holds that a body is cut around: less would cost a
/// part of its own about what sharing it spares.
const SECTION: usize = 65_536;

/// How deep in a body the modules lie whose sections it is cut around: an
/// app's own lie in its component, or in one within it.
const DEPTH: usize = 3;

/// The bytes a component or a module starts with: its magic, its version
/// and its layer.
const HEADER: usize = 8;
/// What a component starts with.
const COMPONENT: &[u8] = b"\0asm\x0d\0\x01\0";
/// The section of a component that holds a module.
const CORE_MODULE: u8 = 1;
/// The section of a component that holds another.
const NESTED: u8 = 4;

/// How hard a part is packed. The hardest, 11, takes thirteen times as long
/// to make an app's parts a tenth smaller.
const QUALITY: i32 = 9;
/// The bits of how far back a packed part refers: as far as one reaches.
const WINDOW: i32 = 20;
/// The same of one packed over another: past itself, to that one's start.
const WINDOW_OVER: i32 = 22;
/// How many bytes are packed or unpacked at once.
const BUFFER: usize = 4_096;

/// The tag of a part packed as it is.
const PLAIN: u8 = 0;
/// The tag of a part packed with Brotli.
const BROTLI: u8 = 1;
/// The tag of a part packed with Brotli over another, its dictionary.
const OVER: u8 = 2;

/// The parts of `body`, in their order, each of 1 to [`Packed::PART`]
/// bytes: together they are the body.
fn parts(body: &[u8]) -> Vec<&[u8]> {
    let mut seams = Vec::new();
    find_seams(body, 0..body.len(), DEPTH, &mut seams);
    seams.push(body.len());
    let mut parts = Vec::new();
    let mut from = 0;
    for seam in seams {
        let run = body.get(from..seam).unwrap_or_default();
        parts.extend(run.chunks(Packed::PART));
        from = from.max(seam);
    }
    parts
}

/// Adds to `seams`, in order, where the large sections start and end of the
/// component that `within` of `body` holds, and of what lies in it, `depth`
/// deep. What does not read as sections has none.
fn find_seams(body: &[u8], within: Range<usize>, depth: usize, seams: &mut Vec<usize>) {
    let Some(depth) = depth.checked_sub(1) else {
        return;
    };
    let Some(held) = body.get(within.clone()) else {
        return;
    };
    let is_component = held.starts_with(COMPONENT);
    let mut at = within.start.saturating_add(HEADER);
    while let Some((id, section)) = section(body, at..within.end) {
        at = section.end;
        if section.len() < SECTION {
            continue;
        }
        seams.push(section.start);
        if is_component && matches!(id, CORE_MODULE | NESTED) {
            find_seams(body, section.clone(), depth, seams);
        }
        seams.push(section.end);
    }
}

/// The section that starts `within` of `body`: its id, and where what it
/// holds lies.
fn section(body: &[u8], within: Range<usize>) -> Option<(u8, Range<usize>)> {
    let mut bytes = body.get(within.clone())?.iter();
    let id = *bytes.next()?;
    let mut size = 0_u64;
    for shift in [0_u32, 7, 14, 21, 28] {
        let byte = *bytes.next()?;
        size |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            let start = within.end.checked_sub(bytes.len())?;
            let end = start.checked_add(usize::try_from(size).ok()?)?;
            return (end <= within.end).then_some((id, start..end));
        }
    }
    None
}

/// A part of the body of an app, packed as it goes to a shard and as the
/// shard keeps it.
///
/// What it holds is told by unpacking it, so a shard that takes one names
/// it by the [digest](Digest::component) of what it unpacks to. How a part
/// packs may change from one version of this to the next: what one unpacks
/// to never does.
///
/// Its bytes are `way u8 | length u32 | packed`, the length that of the part,
/// and those of one over another `way u8 | length u32 | digest | packed`, the
/// digest that of the other.
#[derive(Clone, PartialEq, Eq)]
pub struct Packed(Arc<[u8]>);

/// Bytes that unpack to no part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "a part of an app's body holds 1 to {} bytes, packed with Brotli or not",
    Packed::PART
)]
pub struct BadPart;

impl Packed {
    /// The most bytes a part holds, unpacked.
    pub const PART: usize = 1_048_576;

    /// `part`, packed smaller if it packs.
    #[must_use]
    pub fn new(part: &[u8]) -> Self {
        match deflated(part, WINDOW, &[]) {
            Ok(packed) if packed.len() < part.len() => Self::tagged(BROTLI, part, &packed),
            Ok(_) | Err(_) => Self::plain(part),
        }
    }

    /// `part`, packed over the part `base` packs, of the digest `named`, or
    /// over none unless that makes it less than half of what `base` is, and
    /// of what it is itself: who keeps it keeps `base` for it, however far
    /// the versions drift apart, and however little is in it.
    fn over(part: &[u8], (named, base): (Digest, &Self)) -> Self {
        let over = || {
            let dictionary = base.unpack().ok()?;
            let packed = deflated(part, WINDOW_OVER, &dictionary).ok()?;
            let mut named_first = Vec::new();
            named.encode(&mut named_first);
            named_first.extend(packed);
            let over = Self::tagged(OVER, part, &named_first);
            let most = base.0.len().min(part.len());
            (over.0.len().saturating_mul(2) < most).then_some(over)
        };
        over().unwrap_or_else(|| Self::new(part))
    }

    /// `part` as it is: the same bytes whatever packs it, for a member that
    /// packs one for itself and must keep what the others do.
    #[must_use]
    pub fn plain(part: &[u8]) -> Self {
        Self::tagged(PLAIN, part, part)
    }

    /// `part`, which is `packed` the way `way` tags.
    fn tagged(way: u8, part: &[u8], packed: &[u8]) -> Self {
        // A longer one is no part, which it says when unpacked.
        let length = u32::try_from(part.len()).unwrap_or(u32::MAX);
        Self(
            [&[way], length.to_le_bytes().as_slice(), packed]
                .concat()
                .into(),
        )
    }

    /// `bytes` as they were kept, which [`Packed::unpack`] tells of what.
    #[must_use]
    pub fn kept(bytes: &[u8]) -> Self {
        Self(bytes.into())
    }

    /// Each of `parts` packed, on some of the machine's cores.
    #[must_use]
    pub fn each(parts: &[Unpacked<'_>]) -> Vec<Self> {
        let packed = oleaph_hands::split(parts.to_vec(), hands(parts.len()), |unpacked| {
            Ok::<_, std::convert::Infallible>(match &unpacked.base {
                Some((named, base)) => Self::over(unpacked.part, (*named, base)),
                None => Self::new(unpacked.part),
            })
        });
        let Ok(packed) = packed;
        packed
    }

    /// How many bytes the part holds, as it says: one that unpacks at all
    /// holds as many. It is a bad one that says none, or more than
    /// [`Packed::PART`].
    fn length(&self) -> Result<usize, BadPart> {
        self.read().map(|(_, length, _)| length)
    }

    /// The way it is packed, how long the part is, and what it is packed to.
    fn read(&self) -> Result<(u8, usize, &[u8]), BadPart> {
        let mut reader = Reader::new(&self.0);
        let way = reader.read().map_err(|_| BadPart)?;
        let length = reader.read::<u32>().map_err(|_| BadPart)?;
        let length = usize::try_from(length).map_err(|_| BadPart)?;
        if !(1..=Self::PART).contains(&length) {
            return Err(BadPart);
        }
        Ok((way, length, reader.rest()))
    }

    /// The digest of the part it is packed over, if it is over one.
    #[must_use]
    pub fn base(&self) -> Option<Digest> {
        let (way, _, packed) = self.read().ok()?;
        let named = || Digest::decode(&mut Reader::new(packed)).ok();
        (way == OVER).then(named).flatten()
    }

    /// The part, of one packed over no other.
    ///
    /// # Errors
    ///
    /// When it unpacks to none, or to another length than it says: no more
    /// than that is unpacked.
    pub fn unpack(&self) -> Result<Vec<u8>, BadPart> {
        let (way, length, packed) = self.read()?;
        sized(
            length,
            match way {
                PLAIN => packed.to_vec(),
                BROTLI => inflated(packed, length, Vec::new()).map_err(|_| BadPart)?,
                _ => return Err(BadPart),
            },
        )
    }

    /// The part, packed over what `base` packs.
    fn unpack_over(&self, base: &Self) -> Result<Vec<u8>, BadPart> {
        let (way, length, packed) = self.read()?;
        let mut reader = Reader::new(packed);
        let named = Digest::decode(&mut reader).map_err(|_| BadPart)?;
        let dictionary = base.unpack()?;
        if way != OVER || !named.names_component(&dictionary) {
            return Err(BadPart);
        }
        let part = inflated(reader.rest(), length, dictionary).map_err(|_| BadPart)?;
        sized(length, part)
    }

    /// Its bytes, packed.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

/// `part`, if it is as long as it says.
fn sized(length: usize, part: Vec<u8>) -> Result<Vec<u8>, BadPart> {
    if part.len() == length {
        Ok(part)
    } else {
        Err(BadPart)
    }
}

/// How many bytes it is packed, which may be many.
impl fmt::Debug for Packed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Packed({} bytes)", self.0.len())
    }
}

/// A part of a body yet to be packed, with one it is likely to repeat, if
/// there is any.
#[derive(Debug, Clone)]
pub struct Unpacked<'body> {
    part: &'body [u8],
    lacked: Lacked,
    base: Option<(Digest, Packed)>,
}

impl Unpacked<'_> {
    /// How it was asked for.
    #[must_use]
    pub const fn lacked(&self) -> Lacked {
        self.lacked
    }
}

/// How many threads to pack or unpack `count` parts on.
fn hands(count: usize) -> NonZeroUsize {
    NonZeroUsize::new(count).map_or(NonZeroUsize::MIN, |count| count.min(oleaph_hands::most()))
}

/// `part` as a Brotli stream that refers `window` bits back, into
/// `dictionary` too, as if that came before it.
fn deflated(part: &[u8], window: i32, dictionary: &[u8]) -> io::Result<Vec<u8>> {
    let params = BrotliEncoderParams {
        quality: QUALITY,
        lgwin: window,
        ..BrotliEncoderParams::default()
    };
    let mut packed = Vec::new();
    let _written = BrotliCompressCustomIoCustomDict(
        &mut IoReaderWrapper(&mut &*part),
        &mut IoWriterWrapper(&mut packed),
        &mut [0; BUFFER],
        &mut [0; BUFFER],
        &params,
        StandardAlloc::default(),
        &mut |_, _, _, _| (),
        dictionary,
        io::ErrorKind::UnexpectedEof.into(),
    )?;
    Ok(packed)
}

/// What the Brotli stream `bytes`, over `dictionary`, holds, up to one byte
/// past `length`.
fn inflated(bytes: &[u8], length: usize, dictionary: Vec<u8>) -> io::Result<Vec<u8>> {
    let most = u64::try_from(length).unwrap_or(u64::MAX);
    let mut part = Vec::with_capacity(length);
    let _read = Decompressor::new_with_custom_dict(bytes, BUFFER, dictionary.into())
        .take(most.saturating_add(1))
        .read_to_end(&mut part)?;
    Ok(part)
}

/// The digest of each of `parts`, in their order.
fn digests(parts: &[&[u8]]) -> Vec<Digest> {
    parts.iter().map(|part| Digest::component(part)).collect()
}

#[cfg(test)]
mod tests;
