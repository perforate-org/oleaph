//! What the catalog holds for an object, and for a bucket.

use std::fmt;
use std::io;
use std::num::NonZeroU16;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use md5::{Digest as _, Md5};
use oleaph_client::{ChunkName, MOST_CHUNK};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{AppName, Charge};

use crate::name::ObjectKey;
use crate::upload::Parts;

/// The most bytes an object's body may hold to lie in the catalog
/// itself, beside what the catalog says of it.
pub const MOST_INLINE: usize = 16 << 10;

/// The most bytes the user's metadata of an object may hold, names and
/// values together, as S3 lets it.
pub const MOST_METADATA: usize = 2 << 10;

/// The byte an entry's encoding starts with: the version of its format.
const FORMAT: u8 = 1;

/// The tag of a body that lies in the entry itself.
const INLINE: u8 = 0;

/// The tag of a body that lies in chunks.
const CHUNKS: u8 = 1;

/// The tag of a body that lies in parts.
const PARTS: u8 = 2;

/// The most bytes one put's body may hold: 256 MiB, in 256 chunks, whose
/// names take 8 KiB of the entry.
pub const MOST_BODY: usize = 256 << 20;

/// The most chunks a body lies in.
const MOST_CHUNKS: usize = MOST_BODY.div_ceil(MOST_CHUNK);

/// A moment, in milliseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Moment(u64);

impl Moment {
    /// The moment `time` is, or the epoch for a time before it.
    #[must_use]
    pub fn of(time: SystemTime) -> Self {
        let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
        Self(u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
    }

    /// The moment `millis` milliseconds after the Unix epoch.
    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    /// The milliseconds since the Unix epoch.
    #[must_use]
    pub const fn millis(self) -> u64 {
        self.0
    }
}

/// The MD5 of an object's body, as S3 names one in its `ETag`.
///
/// Tools that copy objects (rclone and the S3 SDKs) compare it with the
/// MD5 of what they sent, so it is MD5 here too; it names the body, it
/// does not guard it.
///
/// A body put in parts is tagged as S3 tags it: the MD5 of its parts'
/// MD5s, and how many parts there were.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ETag {
    md5: [u8; 16],
    parts: Option<NonZeroU16>,
}

impl ETag {
    /// The tag of `body`.
    #[must_use]
    pub fn of(body: &[u8]) -> Self {
        Self::whole(Md5::digest(body).into())
    }

    /// The tag of a body put whole, whose MD5 is `md5`.
    const fn whole(md5: [u8; 16]) -> Self {
        Self { md5, parts: None }
    }

    /// The tag of a body put in `parts`, each tagged so, or `None` for no
    /// parts, more than S3 takes, or a part itself put in parts.
    #[must_use]
    pub fn of_parts(parts: &[Self]) -> Option<Self> {
        let count = NonZeroU16::new(u16::try_from(parts.len()).ok()?)?;
        let mut md5 = Md5::new();
        for part in parts {
            if part.parts.is_some() {
                return None;
            }
            md5.update(part.md5);
        }
        Some(Self {
            md5: md5.finalize().into(),
            parts: Some(count),
        })
    }

    /// Writes the tag: its MD5, and how many parts, or 0.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.md5);
        out.extend_from_slice(&self.parts.map_or(0, NonZeroU16::get).to_le_bytes());
    }

    /// Reads what [`ETag::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            md5: reader.read()?,
            parts: NonZeroU16::new(reader.read()?),
        })
    }
}

/// A text that is no [`ETag`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not an entity tag")]
#[non_exhaustive]
pub struct NotATag;

/// Read as [`fmt::Display`] writes it, with or without its quotes.
impl FromStr for ETag {
    type Err = NotATag;

    fn from_str(text: &str) -> Result<Self, NotATag> {
        let text = text.trim();
        let text = text
            .strip_prefix('"')
            .and_then(|text| text.strip_suffix('"'))
            .unwrap_or(text);
        let (digits, parts) = match text.split_once('-') {
            Some((digits, parts)) => (digits, Some(parts.parse().map_err(|_| NotATag)?)),
            None => (text, None),
        };
        if digits.len() != 32 {
            return Err(NotATag);
        }
        let mut md5 = [0; 16];
        for (byte, pair) in md5.iter_mut().zip(digits.as_bytes().chunks_exact(2)) {
            let pair = std::str::from_utf8(pair).map_err(|_| NotATag)?;
            *byte = u8::from_str_radix(pair, 16).map_err(|_| NotATag)?;
        }
        Ok(Self { md5, parts })
    }
}

/// Written as S3 writes it: the hex digits, and `-` and the number of
/// parts for a body put in parts, in double quotes.
impl fmt::Display for ETag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("\"")?;
        for byte in self.md5 {
            write!(f, "{byte:02x}")?;
        }
        if let Some(parts) = self.parts {
            write!(f, "-{parts}")?;
        }
        f.write_str("\"")
    }
}

/// Where an object's body lies.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Body {
    /// In the catalog's entry itself, at most [`MOST_INLINE`] bytes.
    Inline(Vec<u8>),
    /// In chunks the replicas of the entry's shard hold beside it, in
    /// order: each of [`MOST_CHUNK`] bytes but the last, which holds the
    /// rest.
    Chunks(Vec<ChunkName>),
    /// In the parts it was put in, each recorded beside the catalog's
    /// entries with a body of its own.
    Parts(Parts),
}

/// What is put in a bucket: a body, its type and the user's metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    content_type: String,
    metadata: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Upload {
    /// An upload of `body`, of type `application/octet-stream` and with no
    /// metadata.
    #[must_use]
    pub fn of(body: Vec<u8>) -> Self {
        Self {
            content_type: "application/octet-stream".to_owned(),
            metadata: Vec::new(),
            body,
        }
    }

    /// The same upload, of type `content_type`.
    #[must_use]
    pub fn typed(self, content_type: impl Into<String>) -> Self {
        Self {
            content_type: content_type.into(),
            ..self
        }
    }

    /// The same upload, with `name` (lowercase, as S3 keeps it) set to
    /// `value` in its metadata.
    #[must_use]
    pub fn noting(mut self, name: &str, value: impl Into<String>) -> Self {
        self.metadata.push((name.to_lowercase(), value.into()));
        self
    }

    /// Whether its metadata holds more than [`MOST_METADATA`] bytes.
    pub(crate) fn overnoted(&self) -> Overnoted {
        let bytes = self
            .metadata
            .iter()
            .map(|(name, value)| name.len().saturating_add(value.len()))
            .fold(0_usize, usize::saturating_add);
        if bytes > MOST_METADATA {
            Overnoted::Over
        } else {
            Overnoted::Within
        }
    }

    /// Its body, taken, and what is left of it: its type and metadata.
    pub(crate) fn take_body(mut self) -> (Self, Vec<u8>) {
        let body = std::mem::take(&mut self.body);
        (self, body)
    }

    /// The entry that records it, as put at `created`, with its body in
    /// the entry.
    #[cfg(test)]
    pub(crate) fn entry(mut self, created: Moment) -> Entry {
        let body = std::mem::take(&mut self.body);
        let measured = measure(&body);
        self.recorded(created, measured, Body::Inline(body))
    }

    /// The entry that records it, as put at `created`, with its body in
    /// the chunks `names` names.
    #[cfg(test)]
    pub(crate) fn chunked(mut self, created: Moment, names: Vec<ChunkName>) -> Entry {
        let measured = measure(&std::mem::take(&mut self.body));
        self.recorded(created, measured, Body::Chunks(names))
    }

    /// The entry that records it with a body of `size` bytes tagged
    /// `etag`, which lies as `body` says.
    pub(crate) fn recorded(self, created: Moment, (size, etag): (u64, ETag), body: Body) -> Entry {
        let mut metadata = self.metadata;
        metadata.sort();
        Entry {
            size,
            content_type: self.content_type,
            etag,
            metadata,
            created,
            body,
        }
    }
}

/// Whether an upload's metadata fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Overnoted {
    /// It holds at most [`MOST_METADATA`] bytes.
    Within,
    /// It holds more.
    Over,
}

/// What the catalog records of an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    size: u64,
    content_type: String,
    etag: ETag,
    metadata: Vec<(String, String)>,
    created: Moment,
    body: Body,
}

impl Entry {
    /// The bytes it is recorded as beside `key`, which it is to be of: an
    /// upload in parts that goes on.
    pub(crate) fn encode_of(&self, key: &ObjectKey) -> io::Result<Vec<u8>> {
        let mut record = Vec::new();
        put_bytes(&mut record, key.as_str().as_bytes())?;
        record.extend(self.encode()?);
        Ok(record)
    }

    /// Reads what [`Entry::encode_of`] wrote.
    pub(crate) fn decode_of(record: &[u8]) -> Result<(ObjectKey, Self), DecodeError> {
        let mut reader = Reader::new(record);
        let key = std::str::from_utf8(reader.bytes()?)
            .map_err(|_| DecodeError::Invalid)?
            .parse()
            .map_err(|_| DecodeError::Invalid)?;
        let rest = reader.take(reader.remaining())?;
        Ok((key, Self::decode(rest)?))
    }

    /// How many bytes the body holds.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.size
    }

    /// The body's media type.
    #[must_use]
    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    /// The MD5 of the body.
    #[must_use]
    pub const fn etag(&self) -> ETag {
        self.etag
    }

    /// The user's metadata, by name.
    #[must_use]
    pub fn metadata(&self) -> &[(String, String)] {
        &self.metadata
    }

    /// When it was put.
    #[must_use]
    pub const fn created(&self) -> Moment {
        self.created
    }

    /// Where the body lies.
    #[must_use]
    pub const fn body(&self) -> &Body {
        &self.body
    }

    /// An upload of its type and metadata, with no body.
    pub(crate) fn described(&self) -> Upload {
        Upload {
            content_type: self.content_type.clone(),
            metadata: self.metadata.clone(),
            body: Vec::new(),
        }
    }

    /// The same entry, put again at `created`, as a copy is.
    pub(crate) fn copied(self, created: Moment) -> Self {
        Self { created, ..self }
    }

    /// The entry's bytes in the catalog.
    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = vec![FORMAT];
        out.extend_from_slice(&self.size.to_le_bytes());
        put_bytes(&mut out, self.content_type.as_bytes())?;
        self.etag.encode(&mut out);
        let count = u32::try_from(self.metadata.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        for (name, value) in &self.metadata {
            put_bytes(&mut out, name.as_bytes())?;
            put_bytes(&mut out, value.as_bytes())?;
        }
        out.extend_from_slice(&self.created.0.to_le_bytes());
        match &self.body {
            Body::Inline(body) => {
                out.push(INLINE);
                put_bytes(&mut out, body)?;
            }
            Body::Chunks(names) => {
                out.push(CHUNKS);
                let chunks = u32::try_from(names.len()).map_err(io::Error::other)?;
                out.extend_from_slice(&chunks.to_le_bytes());
                for name in names {
                    out.extend_from_slice(name.as_bytes());
                }
            }
            Body::Parts(parts) => {
                out.push(PARTS);
                parts.encode(&mut out)?;
            }
        }
        Ok(out)
    }

    /// The entry [`Entry::encode`] wrote as `bytes`, after the charge
    /// they begin with, if they begin with one.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let (_charge, bytes) = Charge::split(bytes);
        let mut reader = Reader::new(bytes);
        let format = reader.read::<u8>()?;
        if format != FORMAT {
            return Err(DecodeError::Version(format));
        }
        let size = reader.read::<u64>()?;
        let content_type = text(reader.bytes()?)?;
        let etag = ETag::decode(&mut reader)?;
        let count = reader.read::<u32>()?;
        let mut metadata = Vec::new();
        for _ in 0..count {
            let name = text(reader.bytes()?)?;
            metadata.push((name, text(reader.bytes()?)?));
        }
        let created = Moment(reader.read::<u64>()?);
        let body = match reader.read::<u8>()? {
            INLINE => Body::Inline(reader.bytes()?.to_vec()),
            CHUNKS => Body::Chunks(read_names(&mut reader)?),
            PARTS => Body::Parts(Parts::decode(&mut reader)?),
            tag => return Err(DecodeError::Tag(tag)),
        };
        reader.finish()?;
        if !fits(size, &body) {
            return Err(DecodeError::Invalid);
        }
        Ok(Self {
            size,
            content_type,
            etag,
            metadata,
            created,
            body,
        })
    }
}

/// What the catalog records of a bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bucket {
    created: Moment,
    owner: Option<AppName>,
}

/// The tag of a bucket no app owns.
const UNOWNED: u8 = 0;
/// The tag of a bucket an app owns, its name after it.
const OWNED: u8 = 1;

impl Bucket {
    /// A bucket made at `created`, which `owner` owns if it names an app.
    pub(crate) const fn new(created: Moment, owner: Option<AppName>) -> Self {
        Self { created, owner }
    }

    /// When it was made.
    #[must_use]
    pub const fn created(&self) -> Moment {
        self.created
    }

    /// The app that made it, which alone reaches it, if an app made it.
    #[must_use]
    pub const fn owner(&self) -> Option<&AppName> {
        self.owner.as_ref()
    }

    /// The bucket's bytes in the catalog.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = vec![FORMAT];
        out.extend_from_slice(&self.created.0.to_le_bytes());
        match &self.owner {
            None => out.push(UNOWNED),
            Some(owner) => {
                out.push(OWNED);
                // An app's name is a short label, so it always fits.
                let _fits = put_bytes(&mut out, owner.as_str().as_bytes());
            }
        }
        out
    }

    /// The bucket [`Bucket::encode`] wrote as `bytes`.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let format = reader.read::<u8>()?;
        if format != FORMAT {
            return Err(DecodeError::Version(format));
        }
        let created = Moment(reader.read::<u64>()?);
        let owner = match reader.read::<u8>()? {
            UNOWNED => None,
            OWNED => Some(
                text(reader.bytes()?)?
                    .parse()
                    .map_err(|_| DecodeError::Invalid)?,
            ),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(Self { created, owner })
    }
}

/// The length of `body`, and its tag.
#[cfg(test)]
fn measure(body: &[u8]) -> (u64, ETag) {
    let mut measuring = Measuring::default();
    measuring.update(body);
    measuring.finish()
}

/// The length and tag of a body taken a piece at a time.
#[derive(Debug, Clone, Default)]
pub(crate) struct Measuring {
    size: u64,
    md5: Md5,
}

impl Measuring {
    /// Takes the next `piece` of the body.
    pub(crate) fn update(&mut self, piece: &[u8]) {
        self.size = self
            .size
            .saturating_add(u64::try_from(piece.len()).unwrap_or(u64::MAX));
        self.md5.update(piece);
    }

    /// How many bytes it took.
    pub(crate) const fn size(&self) -> u64 {
        self.size
    }

    /// The body's length, and its tag.
    pub(crate) fn finish(self) -> (u64, ETag) {
        (self.size, ETag::whole(self.md5.finalize().into()))
    }
}

/// Whether `body` holds `size` bytes: all of an inline body, or as many
/// chunks as so many bytes fill.
fn fits(size: u64, body: &Body) -> bool {
    let Ok(size) = usize::try_from(size) else {
        return false;
    };
    match body {
        Body::Inline(bytes) => bytes.len() == size,
        Body::Chunks(names) => names.len() == size.div_ceil(MOST_CHUNK),
        Body::Parts(parts) => u64::try_from(size).is_ok_and(|size| parts.size() == size),
    }
}

/// The names of a body's chunks, after its tag: as many as the size
/// they hold calls for.
fn read_names(reader: &mut Reader<'_>) -> Result<Vec<ChunkName>, DecodeError> {
    let count = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)?;
    if count == 0 || count > MOST_CHUNKS {
        return Err(DecodeError::Invalid);
    }
    (0..count)
        .map(|_| Ok(ChunkName::from_bytes(reader.read()?)))
        .collect()
}

/// `bytes` as UTF-8 text.
fn text(bytes: &[u8]) -> Result<String, DecodeError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::Invalid)
}
