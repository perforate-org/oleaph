//! What names an upload in parts, and the parts a body put so lies in.

use std::fmt;
use std::io;
use std::num::NonZeroU16;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use oleaph_codec::{DecodeError, Reader};

/// The most parts a body may be put in, as S3 takes.
pub const MOST_PARTS: u16 = 10_000;

/// The fewest bytes a part may hold, but the last, as S3 takes: 5 MiB.
pub const LEAST_PART: u64 = 5 << 20;

/// Tells apart the ids made in one process at once.
static MADE: AtomicU64 = AtomicU64::new(0);

/// The id of an upload in parts: 16 bytes, written as 32 hex digits.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UploadId([u8; 16]);

impl UploadId {
    /// A new id for an upload to `at`, a key of a catalog, at `now`: one
    /// no other upload has, as it hashes the key, the moment, the process
    /// and how many ids it made before.
    pub(crate) fn new(at: &[u8], now: SystemTime) -> Self {
        let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
        let mut hasher = blake3::Hasher::new_derive_key("oleaph 2026-12 objects upload id");
        let _hashed = hasher
            .update(at)
            .update(&since.as_nanos().to_le_bytes())
            .update(&std::process::id().to_le_bytes())
            .update(&MADE.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        let mut id = [0; 16];
        hasher.finalize_xof().fill(&mut id);
        Self(id)
    }

    /// Its bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl fmt::Display for UploadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for UploadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "UploadId({self})")
    }
}

/// Why text is not an upload id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not an upload id")]
#[non_exhaustive]
pub struct NotAnUpload;

impl FromStr for UploadId {
    type Err = NotAnUpload;

    /// 32 hex digits.
    fn from_str(text: &str) -> Result<Self, NotAnUpload> {
        let digits = text.as_bytes();
        if digits.len() != 32 {
            return Err(NotAnUpload);
        }
        let mut id = [0; 16];
        for (byte, pair) in id.iter_mut().zip(digits.chunks_exact(2)) {
            let pair = std::str::from_utf8(pair).map_err(|_| NotAnUpload)?;
            *byte = u8::from_str_radix(pair, 16).map_err(|_| NotAnUpload)?;
        }
        Ok(Self(id))
    }
}

/// The parts a body put in parts lies in: the upload they were put by,
/// and each part's number and length, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parts {
    upload: UploadId,
    parts: Vec<(NonZeroU16, u64)>,
}

impl Parts {
    /// The parts `parts` of `upload`, each a number and a length, in
    /// order.
    pub(crate) const fn new(upload: UploadId, parts: Vec<(NonZeroU16, u64)>) -> Self {
        Self { upload, parts }
    }

    /// The upload they were put by.
    #[must_use]
    pub const fn upload(&self) -> UploadId {
        self.upload
    }

    /// Each part's number and length, in order.
    #[must_use]
    pub fn parts(&self) -> &[(NonZeroU16, u64)] {
        &self.parts
    }

    /// How many bytes they hold together.
    pub(crate) fn size(&self) -> u64 {
        self.parts
            .iter()
            .map(|(_, size)| *size)
            .fold(0, u64::saturating_add)
    }

    /// Writes them: the upload, how many parts, and each part's number and
    /// length.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.upload.0);
        let count = u16::try_from(self.parts.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (number, size) in &self.parts {
            out.extend_from_slice(&number.get().to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`Parts::encode`] wrote: at least one part, at most
    /// [`MOST_PARTS`], numbered in rising order.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let upload = UploadId(reader.read()?);
        let count = reader.read::<u16>()?;
        if count == 0 || count > MOST_PARTS {
            return Err(DecodeError::Invalid);
        }
        let mut parts: Vec<(NonZeroU16, u64)> = Vec::new();
        for _ in 0..count {
            let number = NonZeroU16::new(reader.read()?).ok_or(DecodeError::Invalid)?;
            if parts.last().is_some_and(|(last, _)| *last >= number) {
                return Err(DecodeError::Invalid);
            }
            parts.push((number, reader.read()?));
        }
        Ok(Self { upload, parts })
    }
}
